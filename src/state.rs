use chrono::{DateTime, Datelike, Duration as ChronoDuration, Local};
use futures::future::join_all;
use serde::Serialize;
use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, RwLock};

use crate::auth::{TkuSession, TKU_BASE_URL};
use crate::config::{AccountConfig, AppConfig, MonitorConfig, StoredAccount, WebConfig};
use crate::emis::{fetch_tku_emis_timetable, ScheduleSlot};
use crate::qr::{decode_qr_image_bytes, parse_qr_payload};
use crate::rollcall::{execute_number_rollcall, execute_radar_rollcall};
use crate::tron_api::{ApiError, CourseSummary, RollcallSummary, TronClient};

const MAX_RECENT_EVENTS: usize = 60;

#[derive(Debug, Clone, Serialize)]
pub struct LogEvent {
    pub account: String,
    pub timestamp: String,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountBrief {
    pub username: String,
    pub user_name: String,
    pub monitor_enabled: bool,
    pub auth_status: String,
    pub phase: String,
    pub check_count: u64,
    pub course_count: usize,
    pub schedule_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusSnapshot {
    pub school: &'static str,
    pub base_url: &'static str,
    pub active_account: String,
    pub accounts: Vec<AccountBrief>,
    pub username: String,
    pub user_name: String,
    pub user_no: String,
    pub monitor_enabled: bool,
    pub auth_status: String,
    pub phase: String,
    pub check_count: u64,
    pub auto_stop_remaining_secs: Option<i64>,
    pub semester_name: String,
    pub courses: Vec<CourseSummary>,
    pub schedule: Vec<ScheduleSlot>,
    pub active_rollcalls: Vec<RollcallSummary>,
    pub poll_interval_secs: u64,
    pub recent_events: Vec<LogEvent>,
}

pub struct AccountRuntime {
    pub username: String,
    pub session: TkuSession,
    pub api: TronClient,
    inner: RwLock<AccountData>,
    events_tx: broadcast::Sender<LogEvent>,
}

struct AccountData {
    password: String,
    manual_cookie: String,
    monitor_enabled: bool,
    auth_status: String,
    user_name: String,
    user_no: String,
    phase: String,
    check_count: u64,
    stop_at: Option<DateTime<Local>>,
    semester_name: String,
    courses: Vec<CourseSummary>,
    schedule: Vec<ScheduleSlot>,
    active_rollcalls: Vec<RollcallSummary>,
    completed_rollcalls: HashSet<i64>,
    active_schedule_slot_id: Option<String>,
    synced_courses: bool,
    recent_events: VecDeque<LogEvent>,
}

impl AccountRuntime {
    fn from_stored(stored: StoredAccount, events_tx: broadcast::Sender<LogEvent>) -> Arc<Self> {
        let session = TkuSession::new(TKU_BASE_URL).expect("TKU session init");
        let api = TronClient::new(session.client.clone(), TKU_BASE_URL);
        let cookie_path = cookie_cache_path(&stored.username);

        let auth_status = if !stored.manual_cookie.trim().is_empty() {
            if session.apply_manual_cookie(&stored.manual_cookie).unwrap_or(false) {
                "authenticated".to_string()
            } else {
                "cookie_invalid".to_string()
            }
        } else if let Ok(cached) = fs::read_to_string(&cookie_path) {
            if session.apply_manual_cookie(&cached).unwrap_or(false) {
                "authenticated_cached".to_string()
            } else if !stored.password.is_empty() {
                "credentials_ready".to_string()
            } else {
                "unconfigured".to_string()
            }
        } else if !stored.password.is_empty() {
            "credentials_ready".to_string()
        } else {
            "unconfigured".to_string()
        };

        let phase = if stored.monitor_enabled {
            "監控點名中".to_string()
        } else {
            "已暫停".to_string()
        };

        Arc::new(Self {
            username: stored.username.clone(),
            session,
            api,
            events_tx,
            inner: RwLock::new(AccountData {
                password: stored.password,
                manual_cookie: stored.manual_cookie,
                monitor_enabled: stored.monitor_enabled,
                auth_status,
                user_name: String::new(),
                user_no: String::new(),
                phase,
                check_count: 0,
                stop_at: None,
                semester_name: String::new(),
                courses: Vec::new(),
                schedule: stored.schedule,
                active_rollcalls: Vec::new(),
                completed_rollcalls: HashSet::new(),
                active_schedule_slot_id: None,
                synced_courses: false,
                recent_events: VecDeque::with_capacity(MAX_RECENT_EVENTS),
            }),
        })
    }

    pub async fn to_stored(&self) -> StoredAccount {
        let g = self.inner.read().await;
        StoredAccount {
            username: self.username.clone(),
            password: g.password.clone(),
            manual_cookie: g.manual_cookie.clone(),
            monitor_enabled: g.monitor_enabled,
            schedule: g.schedule.clone(),
        }
    }

    pub async fn brief(&self) -> AccountBrief {
        let g = self.inner.read().await;
        AccountBrief {
            username: self.username.clone(),
            user_name: g.user_name.clone(),
            monitor_enabled: g.monitor_enabled,
            auth_status: g.auth_status.clone(),
            phase: g.phase.clone(),
            check_count: g.check_count,
            course_count: g.courses.len(),
            schedule_count: g.schedule.len(),
        }
    }

    pub async fn push_event(&self, level: impl Into<String>, message: impl Into<String>) {
        let msg = message.into();
        let evt = LogEvent {
            account: self.username.clone(),
            timestamp: Local::now().format("%H:%M:%S").to_string(),
            level: level.into(),
            message: format!("[{}] {}", self.username, msg),
        };
        {
            let mut g = self.inner.write().await;
            if g.recent_events.len() >= MAX_RECENT_EVENTS {
                g.recent_events.pop_front();
            }
            g.recent_events.push_back(evt.clone());
        }
        let _ = self.events_tx.send(evt);
    }

    pub async fn toggle_monitor(&self) -> bool {
        let new_val = {
            let mut g = self.inner.write().await;
            g.monitor_enabled = !g.monitor_enabled;
            g.phase = if g.monitor_enabled {
                "監控點名中".to_string()
            } else {
                g.stop_at = None;
                "已暫停".to_string()
            };
            g.monitor_enabled
        };
        self.push_event("info", if new_val { "監控已恢復執行" } else { "監控已暫停" })
            .await;
        new_val
    }

    pub async fn set_auto_stop_minutes(&self, minutes: Option<u64>) -> Option<i64> {
        let stop_at = minutes
            .filter(|&m| m > 0)
            .map(|m| Local::now() + ChronoDuration::minutes(m as i64));
        let remaining = stop_at.map(|t| (t - Local::now()).num_seconds().max(0));
        self.inner.write().await.stop_at = stop_at;
        match minutes.filter(|&m| m > 0) {
            Some(m) => self.push_event("info", format!("已設定定時停止：{} 分鐘後自動暫停", m)).await,
            None => self.push_event("info", "定時停止已設為不限").await,
        }
        remaining
    }

    pub async fn check_and_apply_auto_stop(&self) -> bool {
        let expired = {
            let mut g = self.inner.write().await;
            if let Some(t) = g.stop_at {
                if Local::now() >= t {
                    g.stop_at = None;
                    g.monitor_enabled = false;
                    g.phase = "定時已停止".to_string();
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if expired {
            self.push_event("warn", "已達定時停止時間，監控自動暫停").await;
        }
        expired
    }

    pub async fn evaluate_schedule_auto_toggle(&self) {
        let now = Local::now();
        let wd = now.weekday().number_from_monday() as u8;
        let hhmm = now.format("%H:%M").to_string();

        enum Transition {
            None,
            Start(String),
            Stop,
        }

        let action = {
            let mut g = self.inner.write().await;
            let matched = g
                .schedule
                .iter()
                .find(|s| s.enabled && s.weekday == wd && hhmm >= s.start_time && hhmm <= s.end_time)
                .cloned();

            match matched {
                Some(slot) => {
                    if g.active_schedule_slot_id.as_deref() != Some(slot.id.as_str()) {
                        g.active_schedule_slot_id = Some(slot.id.clone());
                        if !g.monitor_enabled {
                            g.monitor_enabled = true;
                            g.phase = "排程自動監控".to_string();
                            Transition::Start(format!(
                                "已到上課時間（{} {}~{}），自動開啟監控",
                                slot.course_name, slot.start_time, slot.end_time
                            ))
                        } else {
                            Transition::None
                        }
                    } else {
                        Transition::None
                    }
                }
                None => {
                    if g.active_schedule_slot_id.is_some() {
                        g.active_schedule_slot_id = None;
                        if g.monitor_enabled {
                            g.monitor_enabled = false;
                            g.phase = "下課自動暫停".to_string();
                            Transition::Stop
                        } else {
                            Transition::None
                        }
                    } else {
                        Transition::None
                    }
                }
            }
        };

        match action {
            Transition::Start(msg) => self.push_event("info", msg).await,
            Transition::Stop => self.push_event("info", "課程時段結束，自動暫停監控").await,
            Transition::None => {}
        }
    }

    pub async fn invalidate_session(&self) {
        self.session.invalidate_session_cookie();
        let mut g = self.inner.write().await;
        g.auth_status = "expired".to_string();
        g.synced_courses = false;
    }

    pub async fn ensure_login(&self) -> bool {
        if self.session.has_session_cookie() {
            self.inner.write().await.auth_status = "authenticated".to_string();
            return true;
        }
        let password = self.inner.read().await.password.clone();
        if self.username.trim().is_empty() || password.is_empty() {
            self.inner.write().await.auth_status = "unconfigured".to_string();
            return false;
        }
        self.inner.write().await.auth_status = "logging_in".to_string();
        self.push_event("info", "正在執行 TKU Fast SSO 登入...").await;

        match self.session.login_tku_sso(&self.username, &password).await {
            Ok(()) => {
                self.persist_cookie_cache();
                self.inner.write().await.auth_status = "authenticated".to_string();
                self.push_event("info", "TKU Fast SSO 登入成功").await;
                true
            }
            Err(err) => {
                self.inner.write().await.auth_status = "login_failed".to_string();
                self.push_event("error", format!("TKU 登入失敗: {err}")).await;
                false
            }
        }
    }

    pub async fn sync_profile_and_courses(&self) -> Result<(), ApiError> {
        let sem = self.api.fetch_current_semester().await?;
        let sem_name = sem
            .get("current_semester")
            .and_then(|s| s.get("name"))
            .and_then(|v| v.as_str())
            .or_else(|| sem.get("name").and_then(|v| v.as_str()))
            .unwrap_or("")
            .to_string();

        let profile_opt = self.api.fetch_user_profile().await.ok();
        let courses = self.api.fetch_my_courses().await?;
        let course_count = courses.len();
        {
            let mut g = self.inner.write().await;
            if let Some(p) = profile_opt {
                if !p.name.is_empty() {
                    g.user_name = p.name;
                }
                if !p.user_no.is_empty() {
                    g.user_no = p.user_no;
                }
            }
            g.semester_name = sem_name.clone();
            g.courses = courses;
            g.auth_status = "authenticated".to_string();
            g.synced_courses = true;
        }
        self.push_event("info", format!("已同步學期「{}」與 {} 門課程", sem_name, course_count))
            .await;
        Ok(())
    }

    pub async fn poll_rollcalls_once(&self) -> Result<Vec<RollcallSummary>, ApiError> {
        let rollcalls = self.api.fetch_rollcalls().await?;
        let prev_ids: Vec<i64> = {
            let g = self.inner.read().await;
            g.active_rollcalls.iter().map(|r| r.rollcall_id).collect()
        };
        {
            let mut g = self.inner.write().await;
            g.active_rollcalls = rollcalls.clone();
            g.auth_status = "authenticated".to_string();
        }
        for rc in &rollcalls {
            if !prev_ids.contains(&rc.rollcall_id) {
                let kind = if rc.is_number {
                    "數字"
                } else if rc.is_radar {
                    "雷達"
                } else if rc.is_qr {
                    "QR"
                } else {
                    "其他"
                };
                self.push_event(
                    "warn",
                    format!(
                        "偵測到進行中點名 [{}] #{} - {} {}",
                        kind, rc.rollcall_id, rc.course_title, rc.title
                    ),
                )
                .await;
            }
        }
        Ok(rollcalls)
    }

    pub async fn tick_monitor(&self, monitor_cfg: &MonitorConfig) {
        self.evaluate_schedule_auto_toggle().await;
        let (enabled, already_synced) = {
            let g = self.inner.read().await;
            (g.monitor_enabled, g.synced_courses)
        };
        if !enabled {
            return;
        }
        if self.check_and_apply_auto_stop().await {
            return;
        }
        self.inner.write().await.check_count += 1;

        if !self.ensure_login().await {
            return;
        }
        self.inner.write().await.phase = "監控點名中".to_string();

        if !already_synced {
            if let Err(err) = self.sync_profile_and_courses().await {
                if matches!(err, ApiError::Unauthorized(_)) {
                    self.invalidate_session().await;
                    self.push_event("warn", "Cookie 已過期，下次輪詢將自動重登").await;
                } else {
                    self.push_event("warn", format!("同步課程失敗: {err}")).await;
                }
            }
        }

        match self.poll_rollcalls_once().await {
            Ok(rollcalls) if !rollcalls.is_empty() => {
                if let Err(err) = self.process_active_rollcalls(&rollcalls, monitor_cfg).await {
                    if matches!(err, ApiError::Unauthorized(_)) {
                        self.invalidate_session().await;
                        self.push_event("warn", "點名送出時 Session 失效，下次輪詢將自動重登").await;
                    } else {
                        self.push_event("warn", format!("自動點名處理失敗: {err}")).await;
                    }
                }
            }
            Ok(_) => {}
            Err(ApiError::Unauthorized(_)) => {
                self.invalidate_session().await;
                self.push_event("warn", "Session 已失效，下次輪詢將嘗試自動重登").await;
            }
            Err(err) => {
                self.push_event("warn", format!("輪詢點名失敗: {err}")).await;
            }
        }
    }

    async fn process_active_rollcalls(
        &self,
        rollcalls: &[RollcallSummary],
        cfg: &MonitorConfig,
    ) -> Result<(), ApiError> {
        for rc in rollcalls {
            if self.inner.read().await.completed_rollcalls.contains(&rc.rollcall_id) {
                continue;
            }
            if cfg.confirm_delay_secs > 0 {
                tokio::time::sleep(Duration::from_secs(cfg.confirm_delay_secs)).await;
            }
            if let Ok(detail) = self.api.fetch_rollcall_detail(rc.rollcall_id).await {
                let status_str = detail.get("status").and_then(|v| v.as_str()).unwrap_or("");
                let is_closed = detail.get("is_closed").and_then(|v| v.as_bool()).unwrap_or(false);
                if is_closed || status_str == "ended" || status_str == "finished" {
                    self.inner.write().await.completed_rollcalls.insert(rc.rollcall_id);
                    self.push_event("info", format!("點名 #{} 已結束，略過送出", rc.rollcall_id))
                        .await;
                    continue;
                }
            }

            if rc.is_number {
                self.push_event("info", format!("開始自動數字點名 #{}...", rc.rollcall_id))
                    .await;
                if let Some(res) =
                    execute_number_rollcall(&self.api, rc.rollcall_id, &cfg.device_id, cfg.number_concurrency)
                        .await?
                {
                    self.inner.write().await.completed_rollcalls.insert(rc.rollcall_id);
                    self.push_event(
                        "info",
                        format!("數字點名成功 #{}（碼: {}，方式: {}）", res.rollcall_id, res.code, res.method),
                    )
                    .await;
                } else {
                    self.push_event("warn", format!("數字點名 #{} 未命中", rc.rollcall_id))
                        .await;
                }
            } else if rc.is_radar {
                self.push_event("info", format!("開始自動雷達點名 #{}...", rc.rollcall_id))
                    .await;
                if let Some(res) = execute_radar_rollcall(
                    &self.api,
                    rc.rollcall_id,
                    &cfg.device_id,
                    cfg.fallback_latitude,
                    cfg.fallback_longitude,
                )
                .await?
                {
                    self.inner.write().await.completed_rollcalls.insert(rc.rollcall_id);
                    self.push_event(
                        "info",
                        format!("雷達點名成功 #{}（策略: {}）", res.rollcall_id, res.strategy),
                    )
                    .await;
                } else {
                    self.push_event("warn", format!("雷達點名 #{} 簽到失敗", rc.rollcall_id))
                        .await;
                }
            }
        }
        Ok(())
    }

    pub async fn submit_qr_raw(&self, raw: &str, device_id: &str) -> Result<String, String> {
        let parsed = parse_qr_payload(raw).map_err(|e| e.to_string())?;
        let outcome = self
            .api
            .answer_qr_rollcall(parsed.rollcall_id, device_id, &parsed.data)
            .await
            .map_err(|e| e.to_string())?;
        if outcome.accepted {
            self.inner.write().await.completed_rollcalls.insert(parsed.rollcall_id);
            let msg = format!("QR 點名成功 #{}", parsed.rollcall_id);
            self.push_event("info", msg.clone()).await;
            Ok(msg)
        } else {
            let msg = format!("QR 點名失敗 #{}（HTTP {}）", parsed.rollcall_id, outcome.status_code);
            self.push_event("warn", msg.clone()).await;
            Err(msg)
        }
    }

    pub async fn submit_qr_image(&self, bytes: &[u8], device_id: &str) -> Result<String, String> {
        let raw = decode_qr_image_bytes(bytes).map_err(|e| e.to_string())?;
        self.submit_qr_raw(&raw, device_id).await
    }

    pub async fn sync_emis_timetable(&self) -> Result<String, String> {
        let (password, existing) = {
            let g = self.inner.read().await;
            (g.password.clone(), g.schedule.clone())
        };
        let (semester, mut slots) = fetch_tku_emis_timetable(&self.username, &password)
            .await
            .map_err(|e| e.to_string())?;

        let enabled_set: HashSet<String> = existing
            .into_iter()
            .filter(|s| s.enabled)
            .map(|s| s.id)
            .collect();
        for s in &mut slots {
            if enabled_set.contains(&s.id) {
                s.enabled = true;
            }
        }
        let count = slots.len();
        self.inner.write().await.schedule = slots;
        let msg = format!("已從校務系統同步 {} 學期共 {} 堂課表時段", semester, count);
        self.push_event("info", msg.clone()).await;
        Ok(msg)
    }

    pub async fn save_schedule_selection(&self, enabled_ids: &[String]) -> String {
        let set: HashSet<&str> = enabled_ids.iter().map(String::as_str).collect();
        let enabled_count = {
            let mut g = self.inner.write().await;
            for slot in &mut g.schedule {
                slot.enabled = set.contains(slot.id.as_str());
            }
            g.schedule.iter().filter(|s| s.enabled).count()
        };
        let msg = format!("已儲存排程勾選（共啟用 {} 堂自動監控）", enabled_count);
        self.push_event("info", msg.clone()).await;
        msg
    }

    fn persist_cookie_cache(&self) {
        if let Some(cookie) = self.session.export_cookie_header() {
            let path = cookie_cache_path(&self.username);
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(path, cookie);
        }
    }
}

fn cookie_cache_path(username: &str) -> PathBuf {
    let safe: String = username
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    PathBuf::from(format!("state/cookies/{safe}.txt"))
}

#[derive(Clone)]
pub struct SharedState {
    accounts: Arc<RwLock<Vec<Arc<AccountRuntime>>>>,
    monitor_cfg: Arc<RwLock<MonitorConfig>>,
    web_cfg: Arc<RwLock<WebConfig>>,
    config_path: Option<PathBuf>,
    events_tx: broadcast::Sender<LogEvent>,
}

impl SharedState {
    pub fn new(config: AppConfig) -> Self {
        Self::with_config_path(config, Some(PathBuf::from("config.toml")))
    }

    #[cfg(test)]
    pub fn new_in_memory(config: AppConfig) -> Self {
        Self::with_config_path(config, None)
    }

    fn with_config_path(config: AppConfig, config_path: Option<PathBuf>) -> Self {
        let (events_tx, _) = broadcast::channel(256);
        let runtimes: Vec<Arc<AccountRuntime>> = config
            .accounts
            .into_iter()
            .filter(|a| !a.username.trim().is_empty())
            .map(|a| AccountRuntime::from_stored(a, events_tx.clone()))
            .collect();

        Self {
            accounts: Arc::new(RwLock::new(runtimes)),
            monitor_cfg: Arc::new(RwLock::new(config.monitor)),
            web_cfg: Arc::new(RwLock::new(config.web)),
            config_path,
            events_tx,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<LogEvent> {
        self.events_tx.subscribe()
    }

    pub async fn web_pin(&self) -> String {
        self.web_cfg.read().await.pin.clone()
    }

    pub async fn poll_interval_secs(&self) -> u64 {
        self.monitor_cfg.read().await.poll_interval_secs.max(1)
    }

    pub async fn device_id(&self) -> String {
        self.monitor_cfg.read().await.device_id.clone()
    }

    pub async fn all_accounts(&self) -> Vec<Arc<AccountRuntime>> {
        self.accounts.read().await.clone()
    }

    pub async fn get_account(&self, username: Option<&str>) -> Option<Arc<AccountRuntime>> {
        let list = self.accounts.read().await;
        if let Some(target) = username.map(str::trim).filter(|s| !s.is_empty()) {
            list.iter().find(|a| a.username == target).cloned()
        } else {
            list.first().cloned()
        }
    }

    pub async fn snapshot(&self, requested_account: Option<&str>) -> StatusSnapshot {
        let list = self.accounts.read().await.clone();
        let mut briefs = Vec::with_capacity(list.len());
        for acc in &list {
            briefs.push(acc.brief().await);
        }
        let poll_interval_secs = self.poll_interval_secs().await;

        let selected = if let Some(target) = requested_account.map(str::trim).filter(|s| !s.is_empty()) {
            list.iter().find(|a| a.username == target).cloned()
        } else {
            list.first().cloned()
        };

        if let Some(acc) = selected {
            let g = acc.inner.read().await;
            let auto_stop_remaining_secs = g.stop_at.map(|t| (t - Local::now()).num_seconds().max(0));
            StatusSnapshot {
                school: "TKU iClass",
                base_url: TKU_BASE_URL,
                active_account: acc.username.clone(),
                accounts: briefs,
                username: acc.username.clone(),
                user_name: g.user_name.clone(),
                user_no: g.user_no.clone(),
                monitor_enabled: g.monitor_enabled,
                auth_status: g.auth_status.clone(),
                phase: g.phase.clone(),
                check_count: g.check_count,
                auto_stop_remaining_secs,
                semester_name: g.semester_name.clone(),
                courses: g.courses.clone(),
                schedule: g.schedule.clone(),
                active_rollcalls: g.active_rollcalls.clone(),
                poll_interval_secs,
                recent_events: g.recent_events.iter().cloned().collect(),
            }
        } else {
            StatusSnapshot {
                school: "TKU iClass",
                base_url: TKU_BASE_URL,
                active_account: String::new(),
                accounts: briefs,
                username: String::new(),
                user_name: String::new(),
                user_no: String::new(),
                monitor_enabled: false,
                auth_status: "unconfigured".to_string(),
                phase: "尚未新增帳號".to_string(),
                check_count: 0,
                auto_stop_remaining_secs: None,
                semester_name: String::new(),
                courses: Vec::new(),
                schedule: Vec::new(),
                active_rollcalls: Vec::new(),
                poll_interval_secs,
                recent_events: Vec::new(),
            }
        }
    }

    pub async fn persist_config(&self) -> Result<(), String> {
        let Some(ref path) = self.config_path else {
            return Ok(());
        };
        let list = self.accounts.read().await.clone();
        let mut stored = Vec::with_capacity(list.len());
        for acc in &list {
            stored.push(acc.to_stored().await);
        }
        let first_account = stored
            .first()
            .map(|a| AccountConfig {
                username: a.username.clone(),
                password: a.password.clone(),
                manual_cookie: a.manual_cookie.clone(),
            })
            .unwrap_or_default();

        let cfg = AppConfig {
            account: first_account,
            accounts: stored,
            monitor: self.monitor_cfg.read().await.clone(),
            web: self.web_cfg.read().await.clone(),
            schedule: Vec::new(),
        };
        crate::config::save(path, &cfg)
            .map_err(|e| format!("儲存 config.toml 失敗: {e}"))
    }

    pub async fn upsert_account_and_sync(&self, username: &str, password: &str) -> Result<String, String> {
        let user = username.trim().to_string();
        if user.is_empty() || password.is_empty() {
            return Err("請輸入學號與密碼".to_string());
        }

        let acc = {
            let mut list = self.accounts.write().await;
            if let Some(existing) = list.iter().find(|a| a.username == user).cloned() {
                existing.inner.write().await.password = password.to_string();
                existing.invalidate_session().await;
                existing
            } else {
                let created = AccountRuntime::from_stored(
                    StoredAccount {
                        username: user.clone(),
                        password: password.to_string(),
                        manual_cookie: String::new(),
                        monitor_enabled: false,
                        schedule: Vec::new(),
                    },
                    self.events_tx.clone(),
                );
                list.push(created.clone());
                created
            }
        };

        let _ = self.persist_config().await;
        acc.push_event("info", "帳號已儲存，正在登入 iClass 並同步課表...").await;

        let mut notes = Vec::new();
        match acc.session.login_tku_sso(&user, password).await {
            Ok(()) => {
                acc.persist_cookie_cache();
                acc.inner.write().await.auth_status = "authenticated".to_string();
                let _ = acc.sync_profile_and_courses().await;
                let _ = acc.poll_rollcalls_once().await;
                notes.push("iClass 登入成功".to_string());
            }
            Err(err) => {
                acc.inner.write().await.auth_status = "login_failed".to_string();
                notes.push(format!("iClass 登入失敗: {err}"));
            }
        }

        match acc.sync_emis_timetable().await {
            Ok(msg) => notes.push(msg),
            Err(err) => notes.push(format!("EMIS 課表同步失敗: {err}")),
        }

        self.persist_config().await?;
        Ok(notes.join("；"))
    }

    pub async fn remove_account(&self, username: &str) -> Result<String, String> {
        let user = username.trim();
        let removed = {
            let mut list = self.accounts.write().await;
            let before = list.len();
            list.retain(|a| a.username != user);
            list.len() < before
        };
        if !removed {
            return Err("找不到該帳號".to_string());
        }
        let _ = fs::remove_file(cookie_cache_path(user));
        self.persist_config().await?;
        Ok(format!("已移除帳號 {}", user))
    }

    pub async fn tick_all(&self) {
        let cfg = self.monitor_cfg.read().await.clone();
        let list = self.all_accounts().await;
        join_all(list.iter().map(|acc| acc.tick_monitor(&cfg))).await;
    }
}
