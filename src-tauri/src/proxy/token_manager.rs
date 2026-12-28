// Antigravity Shield — AI Proxy & Fleet Management Engine
// Repository: https://github.com/antigravity-hub/Antigravity-Shield

// Cleaned redundant imports
use axum::http::StatusCode;
use dashmap::DashMap;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use tokio_util::sync::CancellationToken;

use crate::proxy::rate_limit::RateLimitTracker;
use crate::proxy::server::{ImagePermit, ImageScheduler};
use crate::proxy::sticky_config::StickySessionConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnDiskAccountState {
    Enabled,
    Disabled,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrackerParserMode {
    Current,
    Baseline,
}

fn classify_rate_limit_reason(error_body: &str) -> crate::proxy::rate_limit::RateLimitReason {
    use crate::proxy::rate_limit::RateLimitReason;

    let body = error_body.to_lowercase();
    let generic_resource_exhausted =
        body.contains("resource has been exhausted") || body.contains("resource_exhausted");
    let explicit_quota_exhausted = body.contains("quota_exhausted")
        || body.contains("quotaresetdelay")
        || body.contains("quota reset")
        || body.contains("quota limit")
        || body.contains("per day")
        || body.contains("daily quota");

    if body.contains("model_capacity") {
        RateLimitReason::ModelCapacityExhausted
    } else if body.contains("per minute")
        || body.contains("rate limit")
        || body.contains("too many requests")
        || (generic_resource_exhausted && !explicit_quota_exhausted)
    {
        RateLimitReason::RateLimitExceeded
    } else if explicit_quota_exhausted || body.contains("exhausted") || body.contains("quota") {
        RateLimitReason::QuotaExhausted
    } else {
        RateLimitReason::Unknown
    }
}

const IMAGE_ACCOUNT_RESELECT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

async fn wait_for_image_account_change(
    changes: &mut tokio::sync::watch::Receiver<u64>,
    remaining: std::time::Duration,
) -> bool {
    if remaining.is_zero() {
        return false;
    }
    tokio::select! {
        result = changes.changed() => result.is_ok(),
        _ = tokio::time::sleep(remaining.min(IMAGE_ACCOUNT_RESELECT_INTERVAL)) => true,
    }
}

async fn wait_for_image_token_selection<T>(
    deadline: tokio::time::Instant,
    selection: impl std::future::Future<Output = T>,
) -> Option<T> {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
        return None;
    }
    tokio::time::timeout(remaining, selection).await.ok()
}

/// Asynchronous safe account JSON updater function
///
/// 使用 `tokio::task::spawn_blocking` 将阻塞的文件 I/O 与 `std::sync::Mutex`
/// 的get操作转移到 Tokio 的阻塞线程池中，避免占用 Tokio Worker Thread，
/// 防止高并发场景下因同步锁争抢导致 Tokio 运行时饥饿（runtime starvation）。
async fn update_account_json(
    path: &std::path::Path,
    update: impl FnOnce(&mut serde_json::Value) + Send + 'static,
) -> Result<(), String> {
    let canonical = std::fs::canonicalize(path)
        .map_err(|e| format!("Invalid account file path: {}", e))?;
    tokio::task::spawn_blocking(move || {
        let _account_write = crate::modules::account::lock_account_file_updates()?;
        let raw = std::fs::read_to_string(&canonical).map_err(|e| format!("Failed to read file: {}", e))?;
        let mut content: serde_json::Value =
            serde_json::from_str(&raw).map_err(|e| format!("Failed to parse JSON: {}", e))?;
        update(&mut content);
        let serialized = serde_json::to_string_pretty(&content)
            .map_err(|e| format!("Failed to serialize JSON: {}", e))?;
        std::fs::write(&canonical, serialized).map_err(|e| format!("Failed to write file: {}", e))
    })
    .await
    .map_err(|e| format!("spawn_blocking panicked: {}", e))?
}

fn unix_timestamp_ceil(time: std::time::SystemTime) -> Option<i64> {
    let since_epoch = time
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .ok()?;
    let seconds = since_epoch
        .as_secs()
        .saturating_add(u64::from(since_epoch.subsec_nanos() > 0));
    i64::try_from(seconds).ok()
}

#[derive(Debug, Clone)]
pub struct ProxyToken {
    pub account_id: String,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: i64,
    pub timestamp: i64,
    pub email: String,
    pub account_path: PathBuf, // Account file path, used for disk persistence
    pub project_id: Option<String>,
    pub subscription_tier: Option<String>, // "FREE" | "PRO" | "ULTRA"
    pub remaining_quota: Option<i32>,      // [FIX #563] Remaining quota for priority sorting
    pub min_quota_pct: Option<i32>,        // [NEW] Minimum remaining quota across all models/buckets
    pub weekly_exhausted: bool,            // [NEW] Whether weekly quota limit has been hit
    pub is_forbidden: bool,                // [NEW] Whether account was marked forbidden
    pub protected_models: HashSet<String>, // [NEW #621]
    pub health_score: f32,                 // [NEW] Health score (0.0 - 1.0)
    pub reset_time: Option<i64>,           // [NEW] Quota refresh timestamp (used for sort optimization)
    pub validation_blocked: bool, // [NEW] Check for validation block (VALIDATION_REQUIRED temporary block)
    pub validation_blocked_until: i64, // [NEW] Timestamp until which the account is blocked
    pub validation_url: Option<String>, // [NEW] Validation URL (#1522)
    pub model_quotas: HashMap<String, i32>, // [OPTIMIZATION] In-memory cache for model-specific quotas
    pub model_limits: HashMap<String, u64>, // [NEW] max_output_tokens per model from quota data
    pub device_profile: Option<crate::models::DeviceProfile>, // [NEW M1] Per-account isolated device fingerprint
}

impl ProxyToken {
    /// Return true if account has healthy quota (>5%) and is not forbidden or weekly exhausted
    pub fn is_quota_healthy(&self, target_model: &str) -> bool {
        if self.is_forbidden || self.weekly_exhausted || self.validation_blocked {
            return false;
        }
        let target_quota = self
            .model_quotas
            .get(target_model)
            .copied()
            .or(self.min_quota_pct)
            .or(self.remaining_quota)
            .unwrap_or(100);
        target_quota > 5
    }
}

/// 403 Classification and Quarantine Protocol
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForbiddenKind {
    /// 1. Validation challenge (VALIDATION_REQUIRED): extract URL, apply 10m cooldown quarantine, do not unregister on disk
    ValidationRequired {
        validation_url: Option<String>,
        cooldown_secs: u64,
    },
    /// 2. Confirmed permanent ban: persist is_forbidden only with explicit evidence
    PermanentPolicyViolation {
        reason: String,
    },
    /// 3. Transient 403 (network/WAF/edge blocking): apply 5m in-memory quarantine, preserve disk integrity
    TransientQuarantine {
        cooldown_secs: u64,
    },
}

/// Extract verification or appeal URL (if present)
pub fn extract_validation_url(error_text: &str) -> Option<String> {
    if let Ok(parsed_json) = serde_json::from_str::<serde_json::Value>(error_text) {
        if let Some(details) = parsed_json.pointer("/error/details").and_then(|v| v.as_array()) {
            for detail in details {
                if let Some(meta) = detail.get("metadata") {
                    if let Some(url) = meta.get("validation_url").and_then(|v| v.as_str()) {
                        return Some(url.to_string());
                    }
                    if let Some(url) = meta.get("appeal_url").and_then(|v| v.as_str()) {
                        return Some(url.to_string());
                    }
                }
            }
        }
    }

    // Fallback regex matching
    let url_regex = regex::Regex::new(r#"https://[^\s"'\\]+"#).ok()?;
    url_regex.find(error_text).map(|m| m.as_str().replace("\\u0026", "&"))
}

/// Three-tier classification for 403 Forbidden error response
pub fn classify_forbidden_error(error_text: &str) -> ForbiddenKind {
    let lower = error_text.to_lowercase();

    // 1. Check for VALIDATION_REQUIRED challenge first
    if error_text.contains("VALIDATION_REQUIRED")
        || lower.contains("verify your account")
        || error_text.contains("validation_url")
        || error_text.contains("appeal_url")
    {
        let url = extract_validation_url(error_text);
        return ForbiddenKind::ValidationRequired {
            validation_url: url,
            cooldown_secs: 600, // 10-minute cooldown
        };
    }

    // 2. Check for confirmed permanent account suspension
    if error_text.contains("CONSUMER_SUSPENDED")
        || error_text.contains("ACCOUNT_DISABLED")
        || error_text.contains("USER_DISABLED")
        || error_text.contains("POLICY_VIOLATION")
        || error_text.contains("TERMS_OF_SERVICE_VIOLATION")
        || lower.contains("account has been disabled")
        || lower.contains("account disabled")
        || lower.contains("has been suspended")
        || lower.contains("violates google's terms of service")
        || lower.contains("violates google terms of service")
        || (lower.contains("terms of service") && (lower.contains("violation") || lower.contains("suspended")))
    {
        return ForbiddenKind::PermanentPolicyViolation {
            reason: error_text.to_string(),
        };
    }

    // 3. All other 403 errors are treated as recoverable transients with 5-minute memory quarantine
    ForbiddenKind::TransientQuarantine {
        cooldown_secs: 300, // 5-minute cooldown
    }
}

/// [NEW M1] In-memory quarantine record
#[derive(Debug, Clone)]
pub struct QuarantineRecord {
    pub quarantined_at: i64,      // Quarantine start timestamp (seconds)
    pub quarantine_until: i64,    // Quarantine expiry timestamp (seconds)
    pub reason: String,
    pub is_validation: bool,
}


tokio::task_local! {
    pub static CURRENT_TARGET_ENV: String;
}

pub struct TokenManager {
    tokens: Arc<DashMap<String, ProxyToken>>, // account_id -> ProxyToken
    current_index: Arc<AtomicUsize>,
    last_used_account: Arc<tokio::sync::Mutex<Option<(String, std::time::Instant)>>>,
    data_dir: PathBuf,
    rate_limit_tracker: Arc<RateLimitTracker>, // 新增: Rate limit tracker
    quarantine_records: Arc<DashMap<String, QuarantineRecord>>, // [NEW M1] In-memory security quarantine pool
    sticky_config: Arc<tokio::sync::RwLock<StickySessionConfig>>, // 新增：Routing & scheduling configuration
    session_accounts: Arc<DashMap<String, String>>, // 新增：Session to account mapping (SessionID -> AccountID)
    preferred_account_id: Arc<tokio::sync::RwLock<Option<String>>>, // [FIX #820] 优先使用的accountID（固定account模式）
    pub preferred_ide_account_id: Arc<tokio::sync::RwLock<Option<String>>>, // [Dual Ingress] Dedicated IDE active account
    pub preferred_platform_account_id: Arc<tokio::sync::RwLock<Option<String>>>, // [Dual Ingress] Dedicated Platform active account
    health_scores: Arc<DashMap<String, f32>>,                       // account_id -> health_score
    circuit_breaker_config: Arc<tokio::sync::RwLock<crate::models::CircuitBreakerConfig>>, // [NEW] 熔断config缓存

    // [NEW] Per-account synchronization lock。
    // Implements Double-Checked Locking to prevent concurrent requests from triggering redundant OAuth refreshes。
    refresh_locks: Arc<DashMap<String, Arc<tokio::sync::Mutex<()>>>>,

    // [NEW] loadCodeAssist (fetch_project_id) 的Async SingleFlight inflight deduplication map
    // Key is account_id, value is observer channel; ensures concurrent requests share a single upstream probe
    load_code_assist_inflight:
        Arc<DashMap<String, tokio::sync::watch::Receiver<Option<Result<String, String>>>>>,

    // [NEW] Tracks consecutive invalid_grant failures to prevent premature deactivation from transient glitches
    invalid_grant_failures: Arc<DashMap<String, u32>>,

    /// Supports graceful shutdown abort for background tasks
    auto_cleanup_handle: Arc<tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    cancel_token: CancellationToken,
    image_scheduler: std::sync::RwLock<Option<Weak<ImageScheduler>>>,
    quota_protection_cache: Arc<std::sync::RwLock<Option<(bool, std::time::Instant)>>>,
}

impl Clone for TokenManager {
    fn clone(&self) -> Self {
        Self {
            tokens: Arc::clone(&self.tokens),
            current_index: Arc::clone(&self.current_index),
            last_used_account: Arc::clone(&self.last_used_account),
            data_dir: self.data_dir.clone(),
            rate_limit_tracker: Arc::clone(&self.rate_limit_tracker),
            quarantine_records: Arc::clone(&self.quarantine_records),
            sticky_config: Arc::clone(&self.sticky_config),
            session_accounts: Arc::clone(&self.session_accounts),
            preferred_account_id: Arc::clone(&self.preferred_account_id),
            preferred_ide_account_id: Arc::clone(&self.preferred_ide_account_id),
            preferred_platform_account_id: Arc::clone(&self.preferred_platform_account_id),
            health_scores: Arc::clone(&self.health_scores),
            circuit_breaker_config: Arc::clone(&self.circuit_breaker_config),
            refresh_locks: Arc::clone(&self.refresh_locks),
            load_code_assist_inflight: Arc::clone(&self.load_code_assist_inflight),
            invalid_grant_failures: Arc::clone(&self.invalid_grant_failures),
            auto_cleanup_handle: Arc::clone(&self.auto_cleanup_handle),
            cancel_token: self.cancel_token.clone(),
            image_scheduler: std::sync::RwLock::new(
                self.image_scheduler
                    .read()
                    .ok()
                    .and_then(|g| g.clone()),
            ),
            quota_protection_cache: Arc::clone(&self.quota_protection_cache),
        }
    }
}

impl TokenManager {
    /// Creates a new TokenManager instance
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            tokens: Arc::new(DashMap::new()),
            current_index: Arc::new(AtomicUsize::new(0)),
            last_used_account: Arc::new(tokio::sync::Mutex::new(None)),
            data_dir,
            rate_limit_tracker: Arc::new(RateLimitTracker::new()),
            quarantine_records: Arc::new(DashMap::new()), // [NEW M1]
            sticky_config: Arc::new(tokio::sync::RwLock::new(StickySessionConfig::default())),
            session_accounts: Arc::new(DashMap::new()),
            preferred_account_id: Arc::new(tokio::sync::RwLock::new(None)), // [FIX #820]
            preferred_ide_account_id: Arc::new(tokio::sync::RwLock::new(None)),
            preferred_platform_account_id: Arc::new(tokio::sync::RwLock::new(None)),
            health_scores: Arc::new(DashMap::new()),
            circuit_breaker_config: Arc::new(tokio::sync::RwLock::new(
                crate::models::CircuitBreakerConfig::default(),
            )),
            refresh_locks: Arc::new(DashMap::new()),
            load_code_assist_inflight: Arc::new(DashMap::new()), // Initialize inflight deduplication table
            invalid_grant_failures: Arc::new(DashMap::new()),
            auto_cleanup_handle: Arc::new(tokio::sync::Mutex::new(None)),
            cancel_token: CancellationToken::new(),
            image_scheduler: std::sync::RwLock::new(None),
            quota_protection_cache: Arc::new(std::sync::RwLock::new(None)),
        }
    }

    /// Safely resolve account file path to prevent directory traversal
    pub fn resolve_account_path(&self, account_id: &str) -> Option<PathBuf> {
        let trimmed = account_id.trim();
        if trimmed.is_empty() || trimmed.len() > 128 {
            return None;
        }
        if !trimmed.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return None;
        }
        let accounts_dir = std::fs::canonicalize(self.data_dir.join("accounts"))
            .unwrap_or_else(|_| self.data_dir.join("accounts"));
        let target = accounts_dir.join(format!("{}.json", trimmed));

        if let Ok(canonical_target) = std::fs::canonicalize(&target) {
            if canonical_target.starts_with(&accounts_dir) && canonical_target.is_file() {
                return Some(canonical_target);
            }
            return None;
        }

        if let Some(parent) = target.parent() {
            if let Ok(canonical_parent) = std::fs::canonicalize(parent) {
                if canonical_parent == accounts_dir {
                    return Some(target);
                }
            }
        }
        None
    }

    /// Check if quota protection is enabled (in-memory cached with 10s TTL)
    pub fn is_quota_protection_enabled(&self) -> bool {
        if let Ok(guard) = self.quota_protection_cache.read() {
            if let Some((enabled, timestamp)) = *guard {
                if timestamp.elapsed() < std::time::Duration::from_secs(10) {
                    return enabled;
                }
            }
        }

        let enabled = crate::modules::config::load_app_config()
            .map(|cfg| cfg.quota_protection.enabled)
            .unwrap_or(false);

        if let Ok(mut guard) = self.quota_protection_cache.write() {
            *guard = Some((enabled, std::time::Instant::now()));
        }

        enabled
    }

    pub(crate) fn register_image_scheduler(&self, scheduler: &Arc<ImageScheduler>) {
        if let Ok(mut slot) = self.image_scheduler.write() {
            *slot = Some(Arc::downgrade(scheduler));
        }
        scheduler.sync_accounts(self.enabled_account_ids());
    }

    pub fn enabled_account_ids(&self) -> Vec<String> {
        self.tokens
            .iter()
            .map(|entry| entry.key().clone())
            .collect()
    }

    pub fn active_profile_count(&self) -> usize {
        self.tokens.len()
    }

    pub fn enabled_account_count(&self) -> usize {
        self.active_profile_count()
    }

    fn sync_image_scheduler_accounts(&self) {
        let scheduler = self
            .image_scheduler
            .read()
            .ok()
            .and_then(|slot| slot.as_ref().and_then(Weak::upgrade));
        if let Some(scheduler) = scheduler {
            scheduler.sync_accounts(self.enabled_account_ids());
        }
    }

    /// Refresh account access_token and update memory/disk with Double-Checked Locking
    pub async fn refresh_account_token(&self, account_id: &str) -> Result<ProxyToken, String> {
        let current_token = self
            .tokens
            .get(account_id)
            .map(|r| r.clone())
            .ok_or_else(|| format!("Account {} not found in token manager", account_id))?;

        let now = chrono::Utc::now().timestamp();
        const TOKEN_REFRESH_BUFFER_SECS: i64 = 600; // Proactively refresh 10 minutes before expiry

        let refresh_mu = self
            .refresh_locks
            .entry(account_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone();

        let _guard = refresh_mu.lock().await;

        // Double check: whether already refreshed by a concurrent task
        if let Some(latest) = self.tokens.get(account_id).map(|r| r.clone()) {
            if now < latest.timestamp - TOKEN_REFRESH_BUFFER_SECS {
                return Ok(latest);
            }
        }

        tracing::info!(
            "🔄 [Token Refresher] Refreshing token for account {} ({})",
            account_id,
            current_token.email
        );

        match crate::modules::oauth::refresh_access_token(
            &current_token.refresh_token,
            Some(account_id),
        )
        .await
        {
            Ok(token_response) => {
                tracing::info!("✅ [Token Refresher] Token refreshed successfully for {}", current_token.email);
                self.invalid_grant_failures.remove(account_id);

                let mut updated = current_token.clone();
                updated.access_token = token_response.access_token.clone();
                updated.expires_in = token_response.expires_in;
                updated.timestamp = now + token_response.expires_in;

                if let Some(mut entry) = self.tokens.get_mut(account_id) {
                    entry.access_token = updated.access_token.clone();
                    entry.expires_in = updated.expires_in;
                    entry.timestamp = updated.timestamp;
                }

                // Asynchronously persist to disk
                let write_path = updated.account_path.clone();
                let access_token = token_response.access_token.clone();
                let expires_in = token_response.expires_in;
                let id_token = token_response.id_token.clone();
                let new_rt = token_response.refresh_token.clone();
                let write_ts = updated.timestamp;
                tokio::task::spawn_blocking(move || {
                    let Ok(_lk) = crate::modules::account::lock_account_file_updates() else { return; };
                    let Ok(raw) = std::fs::read_to_string(&write_path) else { return; };
                    let Ok(mut val) = serde_json::from_str::<serde_json::Value>(&raw) else { return; };
                    val["token"]["access_token"] = access_token.into();
                    val["token"]["expires_in"] = expires_in.into();
                    val["token"]["expiry_timestamp"] = write_ts.into();
                    if let Some(it) = id_token { val["token"]["id_token"] = it.into(); }
                    if let Some(rt) = new_rt { val["token"]["refresh_token"] = rt.into(); }
                    if let Ok(s) = serde_json::to_string_pretty(&val) { let _ = std::fs::write(&write_path, s); }
                });

                Ok(updated)
            }
            Err(e) => {
                tracing::error!(
                    "❌ [Token Refresher] Failed to refresh token for {} ({}): {}",
                    account_id,
                    current_token.email,
                    e
                );
                let is_grant_error =
                    e.contains("\"invalid_grant\"") || e.contains("invalid_grant");
                if is_grant_error {
                    let mut fail_count = self
                        .invalid_grant_failures
                        .entry(account_id.to_string())
                        .or_insert(0);
                    *fail_count += 1;
                    let current_fails = *fail_count;
                    if current_fails >= 2 {
                        tracing::error!(
                            "account {} 连续 {} 次确认为 invalid_grant，正式执行停用",
                            current_token.email,
                            current_fails
                        );
                        let _ = self
                            .disable_account(
                                account_id,
                                &format!("invalid_grant: {}", e),
                            )
                            .await;
                    }
                }
                Err(e)
            }
        }
    }

    /// Scan and refresh expiring tokens 10m in advance to ensure zero latency spikes
    pub async fn proactive_refresh_expiring_tokens(&self) {
        let now = chrono::Utc::now().timestamp();
        const PROACTIVE_THRESHOLD_SECS: i64 = 600; // 10 minutes

        let expiring_account_ids: Vec<String> = self
            .tokens
            .iter()
            .filter(|entry| {
                let token = entry.value();
                now >= token.timestamp - PROACTIVE_THRESHOLD_SECS
            })
            .map(|entry| entry.key().clone())
            .collect();

        if !expiring_account_ids.is_empty() {
            tracing::info!(
                "🔄 [Proactive Token Refresher] Found {} account(s) needing refresh",
                expiring_account_ids.len()
            );
            for account_id in expiring_account_ids {
                let _ = self.refresh_account_token(&account_id).await;
            }
        }
    }

    /// 启动限流记录与内存隔离区自动清理后台任务（每15scheck并清除过期记录，并主动刷新即将过期的 Token）
    pub async fn start_auto_cleanup(&self) {
        let tracker = self.rate_limit_tracker.clone();
        let quarantine_records = self.quarantine_records.clone();
        let cancel = self.cancel_token.child_token();
        let tm = self.clone();

        let handle = tokio::spawn(async move {
            let cleanup_secs = if crate::constants::is_lite_mode() { 60 } else { 15 };
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(cleanup_secs));
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        tracing::info!("Auto-cleanup task received cancel signal");
                        break;
                    }
                    _ = interval.tick() => {
                        let cleaned = tracker.cleanup_expired();
                        if cleaned > 0 {
                            tracing::info!(
                                "Auto-cleanup: Removed {} expired rate limit record(s)",
                                cleaned
                            );
                        }

                        // 清理过期的In-memory quarantine record
                        let now = chrono::Utc::now().timestamp();
                        quarantine_records.retain(|account_id, record| {
                            if now >= record.quarantine_until {
                                tracing::info!(
                                    "🛡️ [Quarantine] Account {} quarantine cooldown expired, restored to pool",
                                    account_id
                                );
                                false
                            } else {
                                true
                            }
                        });

                        // [MODERNIZED M2] Proactive Background Token Refresher
                        tm.proactive_refresh_expiring_tokens().await;
                    }
                }
            }
        });

        // 先 abort 旧任务（防止任务泄漏），再存储新 handle
        let mut guard = self.auto_cleanup_handle.lock().await;
        if let Some(old) = guard.take() {
            old.abort();
            tracing::warn!("Aborted previous auto-cleanup task");
        }
        *guard = Some(handle);

        tracing::info!("Rate limit auto-cleanup and proactive token refresh task started (interval: 15s)");
    }

    /// Load all account profiles from the data directory's `accounts/` folder.
    /// Auto-creates the directory on first run so fresh/empty setups start cleanly.
    pub async fn load_accounts(&self) -> Result<usize, String> {
        let raw_accounts_dir = self.data_dir.join("accounts");
        if !raw_accounts_dir.exists() {
            std::fs::create_dir_all(&raw_accounts_dir)
                .map_err(|e| format!("Failed to create accounts directory: {}", e))?;
        }
        let accounts_dir = std::fs::canonicalize(&raw_accounts_dir)
            .map_err(|e| format!("Invalid or inaccessible accounts directory: {}", e))?;

        // Reload should reflect current on-disk state (accounts can be added/removed/disabled).
        self.tokens.clear();
        self.rate_limit_tracker.clear_all();
        self.sync_image_scheduler_accounts();
        self.current_index.store(0, Ordering::SeqCst);
        {
            let mut last_used = self.last_used_account.lock().await;
            *last_used = None;
        }

        let entries = std::fs::read_dir(&accounts_dir)
            .map_err(|e| format!("Failed to read accounts directory: {}", e))?;

        let mut count = 0;

        for entry in entries {
            let entry = entry.map_err(|e| {
                self.sync_image_scheduler_accounts();
                format!("Failed to read accounts directory entry: {}", e)
            })?;
            let path = entry.path();

            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }

            let canonical_account_path = match std::fs::canonicalize(&path) {
                Ok(p) if p.starts_with(&accounts_dir) => p,
                _ => continue,
            };

            // 尝试加载account
            match self.load_single_account(&canonical_account_path).await {
                Ok(Some(token)) => {
                    let account_id = token.account_id.clone();
                    self.tokens.insert(account_id, token);
                    count += 1;
                }
                Ok(None) => {
                    // 跳过none效account
                }
                Err(e) => {
                    tracing::debug!("加载accountfailed {:?}: {}", canonical_account_path, e);
                }
            }
        }

        self.sync_image_scheduler_accounts();
        Ok(count)
    }

    /// 重新加载指定account（用于quotaupdate后的实时同步）
    pub async fn reload_account(&self, account_id: &str) -> Result<(), String> {
        let path = match self.resolve_account_path(account_id) {
            Some(p) => p,
            None => return Err(format!("Invalid account ID format: {}", account_id)),
        };
        let canonical = std::fs::canonicalize(&path)
            .map_err(|e| format!("account文件不存在或none效: {:?}", e))?;

        match self.load_single_account(&canonical).await {
            Ok(Some(token)) => {
                if !token.validation_blocked {
                    self.quarantine_records.remove(account_id);
                }
                self.tokens.insert(account_id.to_string(), token);
                self.sync_image_scheduler_accounts();
                Ok(())
            }
            Ok(None) => {
                // [FIX] account被disabled或不可用时，从内存池中彻底移除 (Issue #1565)
                // load_single_account returning None means the account should be skipped in its
                // current state (disabled / proxy_disabled / quota_protection / validation_blocked...).
                self.remove_account(account_id);
                Ok(())
            }
            Err(e) => Err(format!("同步accountfailed: {}", e)),
        }
    }

    /// 重新加载所有account
    pub async fn reload_all_accounts(&self) -> Result<usize, String> {
        self.load_accounts().await
    }

    /// 从内存中彻底移除指定account及其关联data (Issue #1477)
    pub fn remove_account(&self, account_id: &str) {
        // ... (省略原有逻辑)
        if self.tokens.remove(account_id).is_some() {
            tracing::info!("[Proxy] Removed account {} from memory cache", account_id);
        }
        self.health_scores.remove(account_id);
        self.rate_limit_tracker.clear(account_id);
        self.session_accounts.retain(|_, v| v != account_id);
        if let Ok(mut preferred) = self.preferred_account_id.try_write() {
            if preferred.as_deref() == Some(account_id) {
                *preferred = None;
                tracing::info!(
                    "[Proxy] Cleared preferred account status for {}",
                    account_id
                );
            }
        }
        self.sync_image_scheduler_accounts();
    }

    /// 根据account ID get完整的 ProxyToken 对象 (v4.1.29)
    pub fn get_token_by_id(&self, account_id: &str) -> Option<ProxyToken> {
        self.tokens.get(account_id).map(|t| t.clone())
    }

    /// Check if an account has been disabled on disk.
    ///
    /// Safety net: avoids selecting a disabled account when the in-memory pool hasn't been
    /// reloaded yet (e.g. fixed account mode / sticky session).
    ///
    /// Note: this is intentionally tolerant to transient read/parse failures (e.g. concurrent
    /// writes). Failures are reported as `Unknown` so callers can skip without purging the in-memory
    /// token pool.
    async fn get_account_state_on_disk(account_path: &std::path::PathBuf) -> OnDiskAccountState {
        let Ok(canonical) = std::fs::canonicalize(account_path) else {
            return OnDiskAccountState::Unknown;
        };

        const MAX_RETRIES: usize = 2;
        const RETRY_DELAY_MS: u64 = 5;

        for attempt in 0..=MAX_RETRIES {
            let content = match tokio::fs::read_to_string(&canonical).await {
                Ok(c) => c,
                Err(e) => {
                    // If the file is gone, the in-memory token is definitely stale.
                    if e.kind() == std::io::ErrorKind::NotFound {
                        return OnDiskAccountState::Disabled;
                    }
                    if attempt < MAX_RETRIES {
                        tokio::time::sleep(std::time::Duration::from_millis(RETRY_DELAY_MS)).await;
                        continue;
                    }
                    tracing::debug!(
                        "Failed to read account file on disk {:?}: {}",
                        account_path,
                        e
                    );
                    return OnDiskAccountState::Unknown;
                }
            };

            let account = match serde_json::from_str::<serde_json::Value>(&content) {
                Ok(v) => v,
                Err(e) => {
                    if attempt < MAX_RETRIES {
                        tokio::time::sleep(std::time::Duration::from_millis(RETRY_DELAY_MS)).await;
                        continue;
                    }
                    tracing::debug!(
                        "Failed to parse account JSON on disk {:?}: {}",
                        account_path,
                        e
                    );
                    return OnDiskAccountState::Unknown;
                }
            };

            let disabled = account
                .get("disabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
                || account
                    .get("proxy_disabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);

            return if disabled {
                OnDiskAccountState::Disabled
            } else {
                OnDiskAccountState::Enabled
            };
        }

        OnDiskAccountState::Unknown
    }

    /// 加载单个account
    async fn load_single_account(&self, path: &PathBuf) -> Result<Option<ProxyToken>, String> {
        let canonical_path = std::fs::canonicalize(path)
            .map_err(|e| format!("Invalid account path: {}", e))?;
        let accounts_dir = std::fs::canonicalize(self.data_dir.join("accounts"))
            .unwrap_or_else(|_| self.data_dir.join("accounts"));
        if !canonical_path.starts_with(&accounts_dir) {
            return Err("Invalid account path: traversal detected".to_string());
        }

        let content = std::fs::read_to_string(&canonical_path).map_err(|e| format!("Failed to read file: {}", e))?;

        let mut account: serde_json::Value =
            serde_json::from_str(&content).map_err(|e| format!("Failed to parse JSON: {}", e))?;

        // [修复 #1344] 先checkaccount是否被手动disabled(非quota保护原因)
        let is_proxy_disabled = account
            .get("proxy_disabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let disabled_reason = account
            .get("proxy_disabled_reason")
            .and_then(|v| v.as_str())
            .unwrap_or("");

        if is_proxy_disabled && disabled_reason != "quota_protection" {
            // Account manually disabled
            tracing::debug!(
                "Account skipped due to manual disable: {:?} (email={}, reason={})",
                path,
                account
                    .get("email")
                    .and_then(|v| v.as_str())
                    .unwrap_or("<unknown>"),
                disabled_reason
            );
            return Ok(None);
        }

        // Check for validation block (VALIDATION_REQUIRED temporary block)
        if account
            .get("validation_blocked")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            tracing::debug!(
                "Skipping validation-blocked account: {:?} (email={})",
                path,
                account
                    .get("email")
                    .and_then(|v| v.as_str())
                    .unwrap_or("<unknown>")
            );
            return Ok(None);
        }

        // 最终checkaccount主开关
        if account
            .get("disabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            tracing::debug!(
                "Skipping disabled account file: {:?} (email={})",
                path,
                account
                    .get("email")
                    .and_then(|v| v.as_str())
                    .unwrap_or("<unknown>")
            );
            return Ok(None);
        }

        // Safety check: verify state on disk again to handle concurrent mid-parse writes
        if Self::get_account_state_on_disk(path).await == OnDiskAccountState::Disabled {
            tracing::debug!("Account file {:?} is disabled on disk, skipping.", path);
            return Ok(None);
        }

        // quota保护check - 只handlequota保护逻辑
        // 这样可以在加载时自动恢复quota已恢复的account
        if self.check_and_protect_quota(&mut account, path).await {
            tracing::debug!(
                "Account skipped due to quota protection: {:?} (email={})",
                path,
                account
                    .get("email")
                    .and_then(|v| v.as_str())
                    .unwrap_or("<unknown>")
            );
            return Ok(None);
        }

        // [兼容性] 再次确认最终status（可能被 check_and_protect_quota 修改）
        if account
            .get("proxy_disabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            tracing::debug!(
                "Skipping proxy-disabled account file: {:?} (email={})",
                path,
                account
                    .get("email")
                    .and_then(|v| v.as_str())
                    .unwrap_or("<unknown>")
            );
            return Ok(None);
        }

        let account_id = account["id"].as_str().ok_or("缺少 id 字段")?.to_string();

        let email = account["email"]
            .as_str()
            .ok_or("缺少 email 字段")?
            .to_string();

        let token_obj = account["token"].as_object().ok_or("缺少 token 字段")?;

        let access_token = token_obj["access_token"]
            .as_str()
            .ok_or("缺少 access_token")?
            .to_string();

        let refresh_token = token_obj["refresh_token"]
            .as_str()
            .ok_or("缺少 refresh_token")?
            .to_string();

        let expires_in = token_obj["expires_in"].as_i64().ok_or("缺少 expires_in")?;

        let timestamp = token_obj["expiry_timestamp"]
            .as_i64()
            .ok_or("缺少 expiry_timestamp")?;

        // project_id 是可选的
        let project_id = token_obj
            .get("project_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());

        // [NEW] 提取订阅等级 (subscription_tier 为 "FREE" | "PRO" | "ULTRA")
        let subscription_tier = account
            .get("quota")
            .and_then(|q| q.get("subscription_tier"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        // [FIX #563] 提取最大剩余quota百分比用于优先级排序 (Option<i32> now)
        let remaining_quota = account
            .get("quota")
            .and_then(|q| self.calculate_quota_stats(q));
        // .filter(|&r| r > 0); // 移除 >0 过滤，因为 0% 也是有效data，只是优先级低

        // [AUTO-SWITCH QUOTA INTEGRATION] Extract minimum remaining quota, weekly exhaustion and forbidden status
        let (min_quota_pct, weekly_exhausted, is_forbidden) = if let Some(q_val) = account.get("quota") {
            let q_data: Option<crate::models::QuotaData> = serde_json::from_value(q_val.clone()).ok();
            if let Some(q) = q_data {
                (
                    Some(q.get_min_remaining_percentage()),
                    q.has_weekly_limit_hit() || q.is_gemini_exhausted(),
                    q.is_forbidden,
                )
            } else {
                (None, false, false)
            }
        } else {
            (None, false, false)
        };

        // 【新增 #621】提取受限model列表
        let protected_models: HashSet<String> = account
            .get("protected_models")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .map(|s| s.to_string())
                    .collect()
            })
            .unwrap_or_default();

        let health_score = self
            .health_scores
            .get(&account_id)
            .map(|v| *v)
            .unwrap_or(1.0);

        // [NEW] 提取最近的quota刷新时间（用于排序优化：刷新时间越近优先级越高）
        let reset_time = self.extract_earliest_reset_time(&account);

        // [OPTIMIZATION] 构建Model quotas内存缓存，避免排序时读取磁盘
        let mut model_quotas = HashMap::new();
        // [NEW] 构建model输出限额内存缓存 (max_output_tokens)
        let mut model_limits: HashMap<String, u64> = HashMap::new();
        let mut discovered_models = Vec::new();
        if let Some(models) = account
            .get("quota")
            .and_then(|q| q.get("models"))
            .and_then(|m| m.as_array())
        {
            for model in models {
                if let (Some(name), Some(pct)) = (
                    model.get("name").and_then(|v| v.as_str()),
                    model.get("percentage").and_then(|v| v.as_i64()),
                ) {
                    // Normalize name to standard ID
                    let standard_id =
                        crate::proxy::common::model_mapping::normalize_to_standard_id(name)
                            .unwrap_or_else(|| name.to_string());
                    model_quotas.insert(standard_id, pct as i32);

                    let (family, version_rank) =
                        crate::proxy::common::model_registry::ModelFamily::classify(name);
                    discovered_models.push(crate::proxy::common::model_registry::DiscoveredModel {
                        id: name.to_string(),
                        display_name: model.get("display_name").and_then(|v| v.as_str()).map(|s| s.to_string()),
                        supports_images: model.get("supports_images").and_then(|v| v.as_bool()).unwrap_or(false),
                        supports_thinking: model.get("supports_thinking").and_then(|v| v.as_bool()).unwrap_or(false),
                        thinking_budget: model.get("thinking_budget").and_then(|v| v.as_i64()).map(|n| n as i32),
                        recommended: model.get("recommended").and_then(|v| v.as_bool()).unwrap_or(false),
                        max_tokens: model.get("max_tokens").and_then(|v| v.as_i64()).map(|n| n as i32),
                        max_output_tokens: model.get("max_output_tokens").and_then(|v| v.as_i64()).map(|n| n as i32),
                        remaining_percentage: pct as i32,
                        reset_time: model.get("reset_time").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        family,
                        version_rank,
                    });
                }
                // [NEW] 解析并缓存 max_output_tokens (按原始 model name，不归一化)
                if let (Some(name), Some(limit)) = (
                    model.get("name").and_then(|v| v.as_str()),
                    model.get("max_output_tokens").and_then(|v| v.as_u64()),
                ) {
                    model_limits.insert(name.to_string(), limit);
                }
            }
        }

        // Register into global DynamicModelRegistry
        let mut deprecated_rules = HashMap::new();
        if let Some(rules) = account.get("quota").and_then(|q| q.get("model_forwarding_rules")).and_then(|r| r.as_object()) {
            for (old_id, new_id) in rules {
                if let Some(new_id_str) = new_id.as_str() {
                    deprecated_rules.insert(old_id.clone(), new_id_str.to_string());
                }
            }
        }
        if !discovered_models.is_empty() {
            crate::proxy::common::model_registry::DynamicModelRegistry::global().register_account_models(
                &account_id,
                discovered_models,
                deprecated_rules,
            );
        }

        if let Some(live_limits) = account
            .get("live_limited_models")
            .and_then(|value| value.as_object())
        {
            let now = chrono::Utc::now().timestamp();
            for (model_key, status) in live_limits {
                let Ok(status) = serde_json::from_value::<crate::models::account::LiveLimitStatus>(
                    status.clone(),
                ) else {
                    continue;
                };
                if !crate::proxy::rate_limit::is_active_persisted_long_image_limit(
                    model_key, &status, now,
                ) {
                    continue;
                }
                let (Ok(until_seconds), Ok(detected_at_seconds)) = (
                    u64::try_from(status.until),
                    u64::try_from(status.detected_at),
                ) else {
                    continue;
                };
                self.rate_limit_tracker.restore_persisted_long_image_limit(
                    &account_id,
                    std::time::SystemTime::UNIX_EPOCH
                        + std::time::Duration::from_secs(until_seconds),
                    std::time::SystemTime::UNIX_EPOCH
                        + std::time::Duration::from_secs(detected_at_seconds),
                    model_key,
                );
            }
        }

        // [NEW] 启动时自动同步持久化的淘汰model路由表，注入热update拦截器
        if let Some(rules) = account
            .get("quota")
            .and_then(|q| q.get("model_forwarding_rules"))
            .and_then(|r| r.as_object())
        {
            for (k, v) in rules {
                if let Some(new_model) = v.as_str() {
                    // Register dynamic forwarding rules (including those mapping to gemini-pro-agent)
                    crate::proxy::common::model_mapping::update_dynamic_forwarding_rules(
                        k.to_string(),
                        new_model.to_string(),
                    );
                }
            }
        }

        Ok(Some(ProxyToken {
            account_id,
            access_token,
            refresh_token,
            expires_in,
            timestamp,
            email,
            account_path: path.clone(),
            project_id,
            subscription_tier,
            remaining_quota,
            min_quota_pct,
            weekly_exhausted,
            is_forbidden,
            protected_models,
            health_score,
            reset_time,
            validation_blocked: account
                .get("validation_blocked")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            validation_blocked_until: account
                .get("validation_blocked_until")
                .and_then(|v| v.as_i64())
                .unwrap_or(0),
            validation_url: account
                .get("validation_url")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            model_quotas,
            model_limits,
            device_profile: account
                .get("device_profile")
                .and_then(|v| serde_json::from_value::<crate::models::DeviceProfile>(v.clone()).ok()),
        }))
    }

    /// Check: account是否应该被quota保护
    /// If quota低于阈值，自动disabledaccount并return true
    async fn check_and_protect_quota(
        &self,
        account_json: &mut serde_json::Value,
        account_path: &PathBuf,
    ) -> bool {
        // 1. 加载quota保护config
        let config = match crate::modules::config::load_app_config() {
            Ok(cfg) => cfg.quota_protection,
            Err(_) => return false, // Config: 加载failed，跳过保护
        };

        if !config.enabled {
            return false; // quota保护未enabled
        }

        // 2. getquotainfo
        // Note：我们需要 clone quotainfo来遍历，避免借用冲突，但修改是针对 account_json 的
        let quota = match account_json.get("quota") {
            Some(q) => q.clone(),
            None => return false, // nonequotainfo，跳过
        };

        // 3. [兼容性 #621] check是否被旧版account级quota保护disabled,尝试恢复并转为model级
        let is_proxy_disabled = account_json
            .get("proxy_disabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let reason = account_json
            .get("proxy_disabled_reason")
            .and_then(|v| v.as_str())
            .unwrap_or("");

        if is_proxy_disabled && reason == "quota_protection" {
            // If 是被旧版account级保护disabled的,尝试恢复并转为model级
            return self
                .check_and_restore_quota(account_json, account_path, &quota, &config)
                .await;
        }

        // [修复 #1344] 不再handle其他disabled原因,让调用方负责check手动disabled

        // 4. getmodel列表
        let models = match quota.get("models").and_then(|m| m.as_array()) {
            Some(m) => m,
            None => return false,
        };

        // 5. [重构] 聚合判定逻辑：按 Standard ID 对account所有型号进行分组
        // 解决如 Pro-Low (0%) 和 Pro-High (100%) 在同一account内导致status冲突的问题
        let mut group_max_percentage: HashMap<String, i32> = HashMap::new();

        for model in models {
            let name = model.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let percentage = model
                .get("percentage")
                .and_then(|v| v.as_i64())
                .unwrap_or(100) as i32;

            if let Some(std_id) =
                crate::proxy::common::model_mapping::normalize_to_standard_id(name)
            {
                let entry = group_max_percentage.entry(std_id).or_insert(-1);
                if percentage > *entry {
                    *entry = percentage;
                }
            }
        }

        // 6. 遍历受监控的 Standard ID，根据组内“最好status”执行locked或恢复
        let threshold = config.threshold_percentage as i32;
        let account_id = account_json
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let mut changed = false;

        for std_id in &config.monitored_models {
            // Get: 该组的最高百分比，如果account没该组型号则视为 100%
            let max_pct = group_max_percentage.get(std_id).cloned().unwrap_or(100);

            if max_pct < threshold {
                // 只有组内所有model都不行，才触发全组保护
                if self
                    .trigger_quota_protection(
                        account_json,
                        &account_id,
                        account_path,
                        max_pct,
                        threshold,
                        std_id,
                    )
                    .await
                    .unwrap_or(false)
                {
                    changed = true;
                }
            } else {
                // 只有全组都好（或者没这型号），才尝试从之前受限status恢复
                let protected_models = account_json
                    .get("protected_models")
                    .and_then(|v| v.as_array());

                let is_protected = protected_models.map_or(false, |arr| {
                    arr.iter().any(|m| m.as_str() == Some(std_id as &str))
                });

                if is_protected {
                    if self
                        .restore_quota_protection(account_json, &account_id, account_path, std_id)
                        .await
                        .unwrap_or(false)
                    {
                        changed = true;
                    }
                }
            }
        }

        let _ = changed; // 避免 unused warning，如果后续逻辑需要可以继续使用

        // 我们不再因为quota原因return true（即不再跳过account），
        // 而是加载并在 get_token 时进行过滤。
        false
    }

    /// 计算account的最大剩余quota百分比（用于排序）
    /// Return: 值: Option<i32> (max_percentage)
    fn calculate_quota_stats(&self, quota: &serde_json::Value) -> Option<i32> {
        let models = match quota.get("models").and_then(|m| m.as_array()) {
            Some(m) => m,
            None => return None,
        };

        let mut max_percentage = 0;
        let mut has_data = false;

        for model in models {
            if let Some(pct) = model.get("percentage").and_then(|v| v.as_i64()) {
                let pct_i32 = pct as i32;
                if pct_i32 > max_percentage {
                    max_percentage = pct_i32;
                }
                has_data = true;
            }
        }

        if has_data {
            Some(max_percentage)
        } else {
            None
        }
    }

    /// 从磁盘读取特定model的 quota 百分比 [FIX] 排序使用目标model的 quota 而非 max
    ///
    /// # 参数
    /// * `account_path` - account JSON 文件路径
    /// * `model_name` - 目标model名称（已标准化）
    #[allow(dead_code)] // 预留给精确quota读取逻辑
    fn get_model_quota_from_json(account_path: &PathBuf, model_name: &str) -> Option<i32> {
        let canonical = std::fs::canonicalize(account_path).ok()?;
        let content = std::fs::read_to_string(&canonical).ok()?;
        let account: serde_json::Value = serde_json::from_str(&content).ok()?;
        let models = account.get("quota")?.get("models")?.as_array()?;

        for model in models {
            if let Some(name) = model.get("name").and_then(|v| v.as_str()) {
                if crate::proxy::common::model_mapping::normalize_to_standard_id(name)
                    .unwrap_or_else(|| name.to_string())
                    == model_name
                {
                    return model
                        .get("percentage")
                        .and_then(|v| v.as_i64())
                        .map(|p| p as i32);
                }
            }
        }
        None
    }

    #[allow(dead_code)]
    fn get_available_models_from_json(account_path: &PathBuf) -> Option<HashSet<String>> {
        let canonical = std::fs::canonicalize(account_path).ok()?;
        let content = std::fs::read_to_string(&canonical).ok()?;
        let account: serde_json::Value = serde_json::from_str(&content).ok()?;
        let models = account.get("quota")?.get("models")?.as_array()?;
        let mut result = HashSet::new();
        for model in models {
            if let Some(name) = model.get("name").and_then(|v| v.as_str()) {
                let normalized = name.trim().to_lowercase();
                if !normalized.is_empty() {
                    result.insert(normalized);
                }
            }
        }
        Some(result)
    }

    fn build_dynamic_model_candidates(model_name: &str) -> Option<Vec<String>> {
        let model = model_name.trim().to_lowercase();
        if model.is_empty() {
            return None;
        }

        // Image models: drift ONLY across versions within the SAME tier
        // (pro-image ↔ pro-image, flash-image ↔ flash-image). Never silently downgrade
        // pro→flash. If the account has no model in the requested tier, the name is left
        // unchanged and upstream returns 404 — which is honest (the account lacks that model).
        // To alias e.g. gemini-3-pro-image to a flash model, use the app's Model Routing Center.
        let pro_image = ["gemini-3-pro-image", "gemini-3.1-pro-image"];
        let flash_image = ["gemini-3-flash-image", "gemini-3.1-flash-image"];
        let is_pro_image = pro_image.contains(&model.as_str());
        let is_flash_image = flash_image.contains(&model.as_str());
        if is_pro_image || is_flash_image {
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            let mut push = |candidate: &str| {
                let c = candidate.to_string();
                if seen.insert(c.clone()) {
                    out.push(c);
                }
            };
            push(&model); // requested first
            if is_pro_image {
                push("gemini-3.1-pro-image");
                push("gemini-3-pro-image");
            } else {
                push("gemini-3.1-flash-image");
                push("gemini-3-flash-image");
            }
            return Some(out);
        }

        let pro_family = [
            "gemini-3-pro",
            "gemini-3-pro-preview",
            "gemini-3-pro-high",
            "gemini-3-pro-low",
            "gemini-3.1-pro",
            "gemini-3.1-pro-preview",
            "gemini-3.1-pro-high",
            "gemini-3.1-pro-low",
            "gemini-pro-agent",
        ];

        if !pro_family.contains(&model.as_str()) {
            return None;
        }

        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut push = |candidate: &str| {
            let c = candidate.to_string();
            if seen.insert(c.clone()) {
                out.push(c);
            }
        };

        // Keep requested model as top priority, then fallback across the same family.
        push(&model);
        push("gemini-pro-agent");
        push("gemini-3.1-pro-preview");
        push("gemini-3-pro-preview");
        push("gemini-3.1-pro-high");
        push("gemini-3-pro-high");
        push("gemini-3.1-pro-low");
        push("gemini-3-pro-low");

        Some(out)
    }

    pub async fn resolve_dynamic_model_for_account(
        &self,
        account_id: &str,
        mapped_model: &str,
    ) -> String {
        // Fast in-memory resolution via DynamicModelRegistry (Zero disk I/O)
        let resolved = crate::proxy::common::model_registry::DynamicModelRegistry::global()
            .resolve_model_for_account(mapped_model, account_id);

        if resolved != mapped_model {
            tracing::info!(
                "[Dynamic-Model-Rewrite] account={} {} -> {}",
                account_id,
                mapped_model,
                resolved
            );
            return resolved;
        }

        let candidates = match Self::build_dynamic_model_candidates(mapped_model) {
            Some(c) => c,
            None => return mapped_model.to_string(),
        };

        let available_models: HashSet<String> = crate::proxy::common::model_registry::DynamicModelRegistry::global()
            .get_available_models(Some(account_id), true)
            .into_iter()
            .collect();

        for candidate in candidates {
            if available_models.contains(&candidate) {
                if candidate != mapped_model.to_lowercase() {
                    tracing::info!(
                        "[Dynamic-Model-Rewrite] account={} {} -> {}",
                        account_id,
                        mapped_model,
                        candidate
                    );
                }
                return candidate;
            }
        }

        mapped_model.to_string()
    }

    /// 测试Helper functions：公开访问 get_model_quota_from_json
    #[cfg(test)]
    pub fn get_model_quota_from_json_for_test(
        account_path: &PathBuf,
        model_name: &str,
    ) -> Option<i32> {
        Self::get_model_quota_from_json(account_path, model_name)
    }

    /// 触发quota保护，限制特定model (Issue #621)
    /// Return:  true 如果发生了改变
    async fn trigger_quota_protection(
        &self,
        account_json: &mut serde_json::Value,
        account_id: &str,
        account_path: &PathBuf,
        current_val: i32,
        threshold: i32,
        model_name: &str,
    ) -> Result<bool, String> {
        // 1. init protected_models 数组（如果不存在）
        if account_json.get("protected_models").is_none() {
            account_json["protected_models"] = serde_json::Value::Array(Vec::new());
        }

        let protected_models = account_json["protected_models"].as_array_mut().unwrap();

        // 2. check是否已存在
        if !protected_models
            .iter()
            .any(|m| m.as_str() == Some(model_name))
        {
            protected_models.push(serde_json::Value::String(model_name.to_string()));

            tracing::info!(
                "account {} 的model {} 因quota受限（{}% < {}%）已被加入保护列表",
                account_id,
                model_name,
                current_val,
                threshold
            );

            // 3. 写入磁盘
            let model_name_owned = model_name.to_string();
            update_account_json(account_path, move |latest| {
                if latest
                    .get("protected_models")
                    .and_then(|value| value.as_array())
                    .is_none()
                {
                    latest["protected_models"] = serde_json::Value::Array(Vec::new());
                }
                let protected_models = latest["protected_models"].as_array_mut().unwrap();
                if !protected_models
                    .iter()
                    .any(|model| model.as_str() == Some(&model_name_owned))
                {
                    protected_models.push(serde_json::Value::String(model_name_owned));
                }
            })
            .await?;

            // [FIX] 触发 TokenManager 的account重新加载信号，确保内存中的 protected_models 同步
            crate::proxy::server::trigger_account_reload(account_id);

            return Ok(true);
        }

        Ok(false)
    }

    /// Check: 并从account级保护恢复（迁移至model级，Issue #621）
    async fn check_and_restore_quota(
        &self,
        account_json: &mut serde_json::Value,
        account_path: &PathBuf,
        quota: &serde_json::Value,
        config: &crate::models::QuotaProtectionConfig,
    ) -> bool {
        // [兼容性] 如果该accountcurrent处于 proxy_disabled=true 且原因是 quota_protection，
        // 我们将其 proxy_disabled 设为 false，但同时update其 protected_models 列表。
        tracing::info!(
            "正在迁移account {} 从全局quota保护模式至model级保护模式",
            account_json
                .get("email")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
        );

        account_json["proxy_disabled"] = serde_json::Value::Bool(false);
        account_json["proxy_disabled_reason"] = serde_json::Value::Null;
        account_json["proxy_disabled_at"] = serde_json::Value::Null;

        let threshold = config.threshold_percentage as i32;
        let mut protected_list = Vec::new();

        if let Some(models) = quota.get("models").and_then(|m| m.as_array()) {
            let mut group_max_percentage: HashMap<String, i32> = HashMap::new();

            for model in models {
                let name = model.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let percentage = model
                    .get("percentage")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0) as i32;

                if let Some(std_id) =
                    crate::proxy::common::model_mapping::normalize_to_standard_id(name)
                {
                    let entry = group_max_percentage.entry(std_id).or_insert(-1);
                    if percentage > *entry {
                        *entry = percentage;
                    }
                }
            }

            for std_id in &config.monitored_models {
                let max_pct = group_max_percentage.get(std_id).cloned().unwrap_or(100);
                if max_pct < threshold {
                    protected_list.push(serde_json::Value::String(std_id.clone()));
                }
            }
        }

        account_json["protected_models"] = serde_json::Value::Array(protected_list.clone());

        let _ = update_account_json(account_path, |latest| {
            latest["proxy_disabled"] = serde_json::Value::Bool(false);
            latest["proxy_disabled_reason"] = serde_json::Value::Null;
            latest["proxy_disabled_at"] = serde_json::Value::Null;
            latest["protected_models"] = serde_json::Value::Array(protected_list);
        })
        .await;

        false // Return:  false 表示现在已可以尝试加载该account（model级过滤会在 get_token 时发生）
    }

    /// 恢复特定model的quota保护 (Issue #621)
    /// Return:  true 如果发生了改变
    async fn restore_quota_protection(
        &self,
        account_json: &mut serde_json::Value,
        account_id: &str,
        account_path: &PathBuf,
        model_name: &str,
    ) -> Result<bool, String> {
        if let Some(arr) = account_json
            .get_mut("protected_models")
            .and_then(|v| v.as_array_mut())
        {
            let original_len = arr.len();
            arr.retain(|m| m.as_str() != Some(model_name));

            if arr.len() < original_len {
                tracing::info!(
                    "account {} 的model {} quota已恢复，移出保护列表",
                    account_id,
                    model_name
                );
                let model_name_owned = model_name.to_string();
                update_account_json(account_path, move |latest| {
                    if let Some(protected_models) = latest
                        .get_mut("protected_models")
                        .and_then(|value| value.as_array_mut())
                    {
                        protected_models.retain(|model| model.as_str() != Some(&model_name_owned));
                    }
                })
                .await?;
                return Ok(true);
            }
        }

        Ok(false)
    }

    /// P2C 算法的候选池大小 - 从前 N 个最优候选中随机选择
    const P2C_POOL_SIZE: usize = 5;

    /// Power of 2 Choices (P2C) 选择算法
    /// 从前 5 个候选中随机选 2 个，选择quota更高的 -> 避免热点
    /// Return: 选中的索引
    ///
    /// # 参数
    /// * `candidates` - 已排序的候选 token 列表
    /// * `attempted` - 已尝试failed的account ID 集合
    /// * `normalized_target` - 归一化后的目标model名
    /// * `quota_protection_enabled` - Whether enabledquota保护
    fn select_with_p2c<'a>(
        &self,
        candidates: &'a [ProxyToken],
        attempted: &HashSet<String>,
        normalized_target: &str,
        quota_protection_enabled: bool,
    ) -> Option<&'a ProxyToken> {
        use rand::Rng;

        // Filter可用 token
        let available: Vec<&ProxyToken> = candidates
            .iter()
            .filter(|t| !attempted.contains(&t.account_id))
            .filter(|t| {
                !quota_protection_enabled || !t.protected_models.contains(normalized_target)
            })
            .collect();

        if available.is_empty() {
            return None;
        }
        if available.len() == 1 {
            return Some(available[0]);
        }

        // 优先选择健康且剩余配额最高的账号（消除随机骰子引起的频繁跳变）
        let healthy: Vec<&ProxyToken> = available
            .iter()
            .filter(|t| t.is_quota_healthy(normalized_target))
            .copied()
            .collect();

        let pool = if !healthy.is_empty() { &healthy } else { &available };

        let selected = pool.iter().max_by_key(|t| {
            t.model_quotas
                .get(normalized_target)
                .copied()
                .or(t.min_quota_pct)
                .or(t.remaining_quota)
                .unwrap_or(0)
        });

        if let Some(&sel) = selected {
            tracing::debug!(
                "🎯 [Deterministic High-Quota Selection] Selected {} (quota: {:?}%)",
                sel.email,
                sel.model_quotas.get(normalized_target).copied().or(sel.min_quota_pct).or(sel.remaining_quota)
            );
            return Some(sel);
        }

        Some(available[0])
    }

    /// 先发送取消信号，再带超时等待任务完成
    ///
    /// # 参数
    /// * `timeout` - 等待任务完成的超时时间
    pub async fn graceful_shutdown(&self, timeout: std::time::Duration) {
        tracing::info!("Initiating graceful shutdown of background tasks...");

        // 发送取消信号给所有后台任务
        self.cancel_token.cancel();

        // 带超时等待任务完成
        match tokio::time::timeout(timeout, self.abort_background_tasks()).await {
            Ok(_) => tracing::info!("All background tasks cleaned up gracefully"),
            Err(_) => tracing::warn!(
                "Graceful cleanup timed out after {:?}, tasks were force-aborted",
                timeout
            ),
        }
    }

    /// 中止并等待所有后台任务完成
    /// abort() 仅set取消标志，必须 await 确认清理完成
    pub async fn abort_background_tasks(&self) {
        Self::abort_task(&self.auto_cleanup_handle, "Auto-cleanup task").await;
    }

    /// 中止单个后台任务并记录结果
    ///
    /// # 参数
    /// * `handle` - 任务句柄的 Mutex 引用
    /// * `task_name` - 任务名称（用于日志）
    async fn abort_task(
        handle: &tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
        task_name: &str,
    ) {
        let Some(handle) = handle.lock().await.take() else {
            return;
        };

        handle.abort();
        match handle.await {
            Ok(()) => tracing::debug!("{} completed", task_name),
            Err(e) if e.is_cancelled() => tracing::info!("{} aborted", task_name),
            Err(e) => tracing::warn!("{} error: {}", task_name, e),
        }
    }

    /// Get: current可用的 Token（支持粘性会话与智能调度）
    /// 参数 `quota_group` 用于区分 "claude" vs "gemini" 组
    /// 参数 `force_rotate` 为 true 时将忽略locked，强制Switch account
    /// 参数 `session_id` 用于跨request维持会话粘性
    /// 参数 `target_model` 用于checkquota保护 (Issue #621)
    pub async fn get_token(
        &self,
        quota_group: &str,
        force_rotate: bool,
        session_id: Option<&str>,
        target_model: &str,
    ) -> Result<(String, String, String, String, u64), String> {
        let excluded_accounts = HashSet::new();
        self.get_token_filtered(
            quota_group,
            force_rotate,
            session_id,
            target_model,
            &excluded_accounts,
        )
        .await
    }

    pub async fn get_image_token(
        &self,
        force_rotate: bool,
        session_id: Option<&str>,
        target_model: &str,
        scheduler: &Arc<ImageScheduler>,
        request_timeout: u64,
    ) -> Result<(String, String, String, String, u64, ImagePermit), (StatusCode, String)> {
        let deadline =
            tokio::time::Instant::now() + std::time::Duration::from_secs(request_timeout);
        let mut scheduler_changes = scheduler.subscribe_changes();

        loop {
            scheduler_changes.borrow_and_update();
            let mut busy_accounts = HashSet::new();

            loop {
                let selection = wait_for_image_token_selection(
                    deadline,
                    self.get_token_filtered(
                        "image_gen",
                        force_rotate,
                        session_id,
                        target_model,
                        &busy_accounts,
                    ),
                )
                .await;
                match selection {
                    None => {
                        return Err((
                            StatusCode::TOO_MANY_REQUESTS,
                            "图片队列等待超时".to_string(),
                        ));
                    }
                    Some(Ok((access_token, project_id, email, account_id, wait_ms))) => {
                        if let Some(permit) = scheduler.try_acquire(&account_id) {
                            return Ok((
                                access_token,
                                project_id,
                                email,
                                account_id,
                                wait_ms,
                                permit,
                            ));
                        }
                        busy_accounts.insert(account_id);
                    }
                    Some(Err(selection_error)) => {
                        if busy_accounts.is_empty() {
                            return Err((
                                StatusCode::SERVICE_UNAVAILABLE,
                                format!("Token error: {}", selection_error),
                            ));
                        }
                        break;
                    }
                }
            }

            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if !wait_for_image_account_change(&mut scheduler_changes, remaining).await {
                return Err((
                    StatusCode::TOO_MANY_REQUESTS,
                    "图片队列等待超时".to_string(),
                ));
            }
        }
    }

    async fn get_token_filtered(
        &self,
        quota_group: &str,
        force_rotate: bool,
        session_id: Option<&str>,
        target_model: &str,
        excluded_accounts: &HashSet<String>,
    ) -> Result<(String, String, String, String, u64), String> {
        // [FIX / Issue #3348] 异步离线handle待重新加载的account，避免阻塞热路径
        let pending_reload = crate::proxy::server::take_pending_reload_accounts();
        if !pending_reload.is_empty() {
            let this = self.clone();
            tokio::spawn(async move {
                for account_id in pending_reload {
                    if let Err(e) = this.reload_account(&account_id).await {
                        tracing::warn!("[Quota] Failed to reload account {}: {}", account_id, e);
                    } else {
                        tracing::info!(
                            "[Quota] Reloaded account {} (protected_models synced)",
                            account_id
                        );
                    }
                }
            });
        }

        // [FIX #1477] check并handle待delete的account（彻底Clear cache）
        let pending_delete = crate::proxy::server::take_pending_delete_accounts();
        for account_id in pending_delete {
            self.remove_account(&account_id);
            tracing::info!(
                "[Proxy] Purged deleted account {} from all caches",
                account_id
            );
        }

        // 【优化 Issue #284, #3348】扩展超时至 15 s，防止高并发下超时
        let timeout_duration = std::time::Duration::from_secs(15);
        match tokio::time::timeout(
            timeout_duration,
            self.get_token_internal(
                quota_group,
                force_rotate,
                session_id,
                target_model,
                excluded_accounts,
            ),
        )
        .await
        {
            Ok(result) => result,
            Err(_) => Err(
                "Token acquisition timeout (15s) - system too busy or deadlock detected".to_string(),
            ),
        }
    }

    /// 内部实现：get Token 的核心逻辑
    async fn get_token_internal(
        &self,
        quota_group: &str,
        force_rotate: bool,
        session_id: Option<&str>,
        target_model: &str,
        excluded_accounts: &HashSet<String>,
    ) -> Result<(String, String, String, String, u64), String> {
        let mut tokens_snapshot: Vec<ProxyToken> =
            self.tokens.iter().map(|e| e.value().clone()).collect();
        tokens_snapshot.retain(|token| {
            !excluded_accounts.contains(&token.account_id)
                && !self.is_quarantined(&token.account_id)
        });
        let mut total = tokens_snapshot.len();
        if total == 0 {
            return Err("Token pool is empty".to_string());
        }

        // [MODERNIZED M1] 动态能力过滤与优雅降级容错机制 (Graceful Capability Filter & Fallback)
        // 定义常量
        const RESET_TIME_THRESHOLD_SECS: i64 = 600; // 10 min阈值

        // 归一化目标model名为标准 ID
        let normalized_target =
            crate::proxy::common::model_mapping::normalize_to_standard_id(target_model)
                .unwrap_or_else(|| target_model.to_string());

        let candidate_count_before = tokens_snapshot.len();

        // Check: 是否有account在quota表中明确注册了该目标model
        let has_explicit_quota = tokens_snapshot
            .iter()
            .any(|t| t.model_quotas.contains_key(&normalized_target));

        if has_explicit_quota {
            // If 存在明确记录该Model quotas的account，保留拥有quota或者quota尚未拉取(model_quotas 为empty)的健康account
            tokens_snapshot.retain(|t| {
                t.model_quotas.contains_key(&normalized_target) || t.model_quotas.is_empty()
            });
        } else if candidate_count_before > 0 {
            // 优雅降级容错机制 (Graceful Capability Fallback):
            // If 没有account明确包含该model的quota键（例如尚未拉取完整quota表，或者目标是未在quota字典硬编码的model别名如 gemini-3.8-flash），
            // 绝不允许将所有健康account一网打尽并return 503 "No accounts available with quota for model" 假死error！
            // 此时放行所有健康account进入轮询，并通过后续排序优先调度 PRO 和 ULTRA account。
            tracing::warn!(
                "[Capability Fallback] Model '{}' (normalized: '{}') has no explicit quota key in snapshot. Retaining all {} healthy account(s) prioritizing PRO/ULTRA.",
                target_model,
                normalized_target,
                candidate_count_before
            );
        }

        if tokens_snapshot.is_empty() {
            return Err("Token pool is empty".to_string());
        }

        tokens_snapshot.sort_by(|a, b| {
            // Priority -1 (Anti-Deadlock): Positive-quota accounts MUST always sort ahead of zero-quota accounts
            // so a drained high-tier account never starves healthy lower-tier accounts.
            let quota_a = a
                .model_quotas
                .get(&normalized_target)
                .copied()
                .or(a.remaining_quota)
                .unwrap_or(0);
            let quota_b = b
                .model_quotas
                .get(&normalized_target)
                .copied()
                .or(b.remaining_quota)
                .unwrap_or(0);
            let has_quota_a = quota_a > 0;
            let has_quota_b = quota_b > 0;
            if has_quota_a != has_quota_b {
                return has_quota_b.cmp(&has_quota_a);
            }

            // Priority 0: 严格的订阅等级排序 (ULTRA > PRO > PLUS > FREE)
            // user要求：轮询应当遵循 Ultra -> Pro -> Plus -> Free
            let tier_priority = |tier: &Option<String>| {
                let t = tier.as_deref().unwrap_or("").to_lowercase();
                if t.contains("ultra") {
                    0
                } else if t.contains("pro") {
                    1
                } else if t.contains("plus") {
                    2
                } else if t.contains("free") {
                    3
                } else {
                    4
                }
            };

            let tier_cmp =
                tier_priority(&a.subscription_tier).cmp(&tier_priority(&b.subscription_tier));
            if tier_cmp != std::cmp::Ordering::Equal {
                return tier_cmp;
            }

            // Priority 1: 目标model的 quota (higher is better) -> 保护低quotaaccount

            let quota_cmp = quota_b.cmp(&quota_a);
            if quota_cmp != std::cmp::Ordering::Equal {
                return quota_cmp;
            }

            // Priority 2: Health score (higher is better)
            let health_cmp = b
                .health_score
                .partial_cmp(&a.health_score)
                .unwrap_or(std::cmp::Ordering::Equal);
            if health_cmp != std::cmp::Ordering::Equal {
                return health_cmp;
            }

            // Priority 3: Reset time (earlier is better, but only if diff > 10 min)
            let reset_a = a.reset_time.unwrap_or(i64::MAX);
            let reset_b = b.reset_time.unwrap_or(i64::MAX);
            if (reset_a - reset_b).abs() >= RESET_TIME_THRESHOLD_SECS {
                reset_a.cmp(&reset_b)
            } else {
                std::cmp::Ordering::Equal
            }
        });

        // 【调试日志】打印排序后的account顺序（显示目标model的 quota）
        tracing::debug!(
            "🔄 [Token Rotation] target={} Accounts: {:?}",
            normalized_target,
            tokens_snapshot
                .iter()
                .map(|t| format!(
                    "{}(quota={}%, reset={:?}, health={:.2})",
                    t.email,
                    t.model_quotas.get(&normalized_target).copied().unwrap_or(0),
                    t.reset_time.map(|ts| {
                        let now = chrono::Utc::now().timestamp();
                        let diff_secs = ts - now;
                        if diff_secs > 0 {
                            format!("{}m", diff_secs / 60)
                        } else {
                            "now".to_string()
                        }
                    }),
                    t.health_score
                ))
                .collect::<Vec<_>>()
        );

        // 0. 读取currentRouting & scheduling configuration
        let scheduling = self.sticky_config.read().await.clone();
        use crate::proxy::sticky_config::SchedulingMode;

        // 【新增 / Issue #3348】checkquota保护Whether enabled（优先从内存缓存读取，避免热路径读盘）
        let quota_protection_enabled = self.is_quota_protection_enabled();

        // ===== [FIX #820 & Dual Ingress] 目标隔离型固定账号模式与配额预警调度 =====
        let detected_target = CURRENT_TARGET_ENV.try_with(|t| t.clone()).ok();
        let mut preferred_id = match detected_target.as_deref() {
            Some("ide") => self.preferred_ide_account_id.read().await.clone(),
            Some("platform") => self.preferred_platform_account_id.read().await.clone(),
            _ => self.preferred_account_id.read().await.clone(),
        };

        // 如果未显式配置 preferred_id，根据目标环境自动同步 Shield IDE/Platform 的当前激活账号
        if preferred_id.is_none() {
            if let Ok(targets) = crate::modules::account::get_active_target_accounts() {
                let target_acc_id = match detected_target.as_deref() {
                    Some("ide") => targets.ide.or(targets.platform),
                    Some("platform") => targets.platform.or(targets.ide),
                    _ => targets.ide.or(targets.platform).or(targets.agy),
                };
                if let Some(acc_id) = target_acc_id {
                    if tokens_snapshot.iter().any(|t| t.account_id == acc_id) {
                        preferred_id = Some(acc_id);
                    }
                }
            }
        }

        if let Some(ref pref_id) = preferred_id {
            // 查找优先account
            if let Some(preferred_token) = tokens_snapshot
                .iter()
                .find(|t| &t.account_id == pref_id)
                .cloned()
            {
                // Check: account是否可用（未限流、未被quota保护）
                match Self::get_account_state_on_disk(&preferred_token.account_path).await {
                    OnDiskAccountState::Disabled => {
                        tracing::warn!(
                            "🔒 [FIX #820] Preferred account {} is disabled on disk, purging and falling back",
                            preferred_token.email
                        );
                        self.remove_account(&preferred_token.account_id);
                        tokens_snapshot.retain(|t| t.account_id != preferred_token.account_id);
                        total = tokens_snapshot.len();

                        {
                            let mut preferred = self.preferred_account_id.write().await;
                            if preferred.as_deref() == Some(pref_id.as_str()) {
                                *preferred = None;
                            }
                        }

                        if total == 0 {
                            return Err("Token pool is empty".to_string());
                        }
                    }
                    OnDiskAccountState::Unknown => {
                        tracing::warn!(
                            "🔒 [FIX #820] Preferred account {} state on disk is unavailable, falling back",
                            preferred_token.email
                        );
                        // Don't purge on transient read/parse failures; just skip this token for this request.
                        tokens_snapshot.retain(|t| t.account_id != preferred_token.account_id);
                        total = tokens_snapshot.len();
                        if total == 0 {
                            return Err("Token pool is empty".to_string());
                        }
                    }
                    OnDiskAccountState::Enabled => {
                        let normalized_target =
                            crate::proxy::common::model_mapping::normalize_to_standard_id(
                                target_model,
                            )
                            .unwrap_or_else(|| target_model.to_string());

                        let is_rate_limited = self
                            .is_rate_limited(&preferred_token.account_id, Some(&normalized_target))
                            .await;
                        let is_quota_protected = quota_protection_enabled
                            && preferred_token
                                .protected_models
                                .contains(&normalized_target);
                        let is_quota_healthy = preferred_token.is_quota_healthy(&normalized_target);

                        if !is_rate_limited && !is_quota_protected && is_quota_healthy {
                            tracing::info!(
                                "🔒 [Persistent Pinned] Using active account: {} (quota: {:?}%)",
                                preferred_token.email,
                                preferred_token.min_quota_pct.or(preferred_token.remaining_quota)
                            );

                            // 锁定 preferred_account_id 确保后续请求持续命中同一账号（按目标环境隔离）
                            match detected_target.as_deref() {
                                Some("ide") => {
                                    let mut preferred = self.preferred_ide_account_id.write().await;
                                    *preferred = Some(preferred_token.account_id.clone());
                                }
                                Some("platform") => {
                                    let mut preferred = self.preferred_platform_account_id.write().await;
                                    *preferred = Some(preferred_token.account_id.clone());
                                }
                                _ => {
                                    let mut preferred = self.preferred_account_id.write().await;
                                    *preferred = Some(preferred_token.account_id.clone());
                                }
                            }

                            // 直接使用优先account，跳过轮询逻辑
                            let mut token = preferred_token.clone();

                            // [MODERNIZED M2] check token 是否过期并平滑刷新（Double-Checked Locking 防并发）
                            let now = chrono::Utc::now().timestamp();
                            if now >= token.timestamp - 90 {
                                if let Ok(refreshed) = self.refresh_account_token(&token.account_id).await {
                                    token = refreshed;
                                }
                            }

                            // 确保有 project_id (filter empty strings to trigger re-fetch)
                            let project_id = if let Some(pid) = &token.project_id {
                                if pid.is_empty() {
                                    None
                                } else {
                                    Some(pid.clone())
                                }
                            } else {
                                None
                            };
                            let project_id = if let Some(pid) = project_id {
                                pid
                            } else {
                                match crate::proxy::project_resolver::fetch_project_id(
                                    &token.access_token,
                                )
                                .await
                                {
                                    Ok(pid) => {
                                        if let Some(mut entry) =
                                            self.tokens.get_mut(&token.account_id)
                                        {
                                            entry.project_id = Some(pid.clone());
                                        }
                                        // [FIX] 写盘后台化：project_id 已写入内存，磁盘持久化不阻塞热路径
                                        {
                                            let write_path = token.account_path.clone();
                                            let pid_clone = pid.clone();
                                            tokio::task::spawn_blocking(move || {
                                                let Ok(_lk) = crate::modules::account::lock_account_file_updates() else { return; };
                                                let Ok(raw) = std::fs::read_to_string(&write_path) else { return; };
                                                let Ok(mut val) = serde_json::from_str::<serde_json::Value>(&raw) else { return; };
                                                val["token"]["project_id"] = pid_clone.into();
                                                if let Ok(s) = serde_json::to_string_pretty(&val) { let _ = std::fs::write(&write_path, s); }
                                            });
                                        }
                                        pid
                                    }
                                    Err(_) => "bamboo-precept-lgxtn".to_string(), // fallback
                                }
                            };

                            return Ok((
                                token.access_token,
                                project_id,
                                token.email,
                                token.account_id,
                                0,
                            ));
                        } else {
                            let reason = if is_rate_limited {
                                "rate-limited"
                            } else if !is_quota_healthy {
                                "quota exhausted (<=5% or weekly limit reached)"
                            } else {
                                "quota-protected"
                            };
                            tracing::warn!(
                                "🔄 [Preemptive Auto-Switch] Active account {} is {} (quota: {:?}%), executing atomic handover to healthy standby...",
                                preferred_token.email,
                                reason,
                                preferred_token.min_quota_pct.or(preferred_token.remaining_quota)
                            );

                            // 从排序完备的 tokens_snapshot 中寻找最高配额的健康备选账号
                            let mut standby_token = None;
                            for cand in &tokens_snapshot {
                                if cand.account_id != preferred_token.account_id
                                    && cand.is_quota_healthy(&normalized_target)
                                    && !self.is_rate_limited(&cand.account_id, Some(&normalized_target)).await
                                    && !self.is_quarantined(&cand.account_id)
                                    && !(quota_protection_enabled && cand.protected_models.contains(&normalized_target))
                                {
                                    standby_token = Some(cand.clone());
                                    break;
                                }
                            }

                            if let Some(standby) = standby_token {
                                tracing::info!(
                                    "🔄 [Preemptive Auto-Switch] Successfully switched proxy from {} to {} (new quota: {:?}%)",
                                    preferred_token.email,
                                    standby.email,
                                    standby.min_quota_pct.or(standby.remaining_quota)
                                );
                                // 原子切换 preferred 账号
                                {
                                    let mut pref = self.preferred_account_id.write().await;
                                    *pref = Some(standby.account_id.clone());
                                }

                                let mut token = standby.clone();
                                let now = chrono::Utc::now().timestamp();
                                if now >= token.timestamp - 90 {
                                    if let Ok(refreshed) = self.refresh_account_token(&token.account_id).await {
                                        token = refreshed;
                                    }
                                }
                                let project_id = if let Some(pid) = &token.project_id {
                                    if pid.is_empty() { None } else { Some(pid.clone()) }
                                } else { None };
                                let project_id = if let Some(pid) = project_id {
                                    pid
                                } else {
                                    match crate::proxy::project_resolver::fetch_project_id(&token.access_token).await {
                                        Ok(pid) => {
                                            if let Some(mut entry) = self.tokens.get_mut(&token.account_id) {
                                                entry.project_id = Some(pid.clone());
                                            }
                                            let write_path = token.account_path.clone();
                                            let pid_clone = pid.clone();
                                            tokio::task::spawn_blocking(move || {
                                                let Ok(_lk) = crate::modules::account::lock_account_file_updates() else { return; };
                                                let Ok(raw) = std::fs::read_to_string(&write_path) else { return; };
                                                let Ok(mut val) = serde_json::from_str::<serde_json::Value>(&raw) else { return; };
                                                val["token"]["project_id"] = pid_clone.into();
                                                if let Ok(s) = serde_json::to_string_pretty(&val) { let _ = std::fs::write(&write_path, s); }
                                            });
                                            pid
                                        }
                                        Err(_) => "bamboo-precept-lgxtn".to_string(),
                                    }
                                };
                                return Ok((token.access_token, project_id, token.email, token.account_id, 0));
                            }
                        }
                    }
                }
            } else {
                tracing::warn!("🔒 [FIX #820] Preferred account {} not found in pool, falling back to round-robin", pref_id);
            }
        }
        // ===== [END FIX #820] =====

        // 【优化 Issue #284】将锁操作移到循环外，避免重复get锁
        // 预先get last_used_account 的快照，避免在循环中多次加锁
        let last_used_account_id = if quota_group != "image_gen" {
            let last_used = self.last_used_account.lock().await;
            last_used.clone()
        } else {
            None
        };

        let mut attempted: HashSet<String> = HashSet::new();
        let mut last_error: Option<String> = None;
        let mut need_update_last_used: Option<(String, std::time::Instant)> = None;

        for attempt in 0..total {
            let rotate = force_rotate || attempt > 0;

            // ===== 【核心】粘性会话与智能调度逻辑 =====
            let mut target_token: Option<ProxyToken> = None;

            // 归一化目标model名为标准 ID，用于quota保护check
            let normalized_target =
                crate::proxy::common::model_mapping::normalize_to_standard_id(target_model)
                    .unwrap_or_else(|| target_model.to_string());

            // 模式 A: 粘性会话handle (CacheFirst 或 Balance 且有 session_id)
            if !rotate
                && session_id.is_some()
                && scheduling.mode != SchedulingMode::PerformanceFirst
            {
                let sid = session_id.unwrap();

                // 1. check会话是否已绑定account
                if let Some(bound_id) = self.session_accounts.get(sid).map(|v| v.clone()) {
                    // [FIX] 先通过 account_id 找到对应的account，get其 email
                    // 2. 转换 email -> account_id check绑定的account是否限流
                    if let Some(bound_token) =
                        tokens_snapshot.iter().find(|t| t.account_id == bound_id)
                    {
                        let key = self
                            .email_to_account_id(&bound_token.email)
                            .unwrap_or_else(|| bound_token.account_id.clone());
                        // [FIX] Pass None for specific model wait time if not applicable
                        let reset_sec = self.rate_limit_tracker.get_remaining_wait(&key, None);
                        let is_healthy = bound_token.is_quota_healthy(&normalized_target);
                        if reset_sec > 0 || !is_healthy {
                            // 【修复 Issue #284 & 配额保护】立即解绑并Switch account
                            tracing::debug!(
                                "Sticky Session: Bound account {} is rate-limited ({}s) or quota exhausted (healthy: {}), unbinding and switching.",
                                bound_token.email, reset_sec, is_healthy
                            );
                            self.session_accounts.remove(sid);
                        } else if !attempted.contains(&bound_id)
                            && !self.is_quarantined(&bound_id)
                            && !(quota_protection_enabled
                                && bound_token.protected_models.contains(&normalized_target))
                        {
                            // 3. account可用且未被标记为尝试failed，优先复用
                            tracing::debug!("Sticky Session: Successfully reusing bound account {} for session {}", bound_token.email, sid);
                            target_token = Some(bound_token.clone());
                        } else if quota_protection_enabled
                            && bound_token.protected_models.contains(&normalized_target)
                        {
                            tracing::debug!("Sticky Session: Bound account {} is quota-protected for model {} [{}], unbinding and switching.", bound_token.email, normalized_target, target_model);
                            self.session_accounts.remove(sid);
                        }
                    } else {
                        // 绑定的account已不存在（可能被delete），解绑
                        tracing::debug!(
                            "Sticky Session: Bound account not found for session {}, unbinding",
                            sid
                        );
                        self.session_accounts.remove(sid);
                    }
                }
            }

            // 模式 B: 原子化 60s 全局locked (针对none session_id 情况的default保护)
            // [FIX] 性能优先模式应跳过 60s locked；
            if target_token.is_none()
                && !rotate
                && quota_group != "image_gen"
                && scheduling.mode != SchedulingMode::PerformanceFirst
            {
                // [OPTIMIZE] 使用预先get的快照，不再在循环内加锁
                if let Some((account_id, last_time)) = &last_used_account_id {
                    // [FIX #3] 60s locked逻辑应check `attempted` 集合，避免重复尝试failed的account
                    if last_time.elapsed().as_secs() < 60 && !attempted.contains(account_id) {
                        if let Some(found) =
                            tokens_snapshot.iter().find(|t| &t.account_id == account_id)
                        {
                            // [FIX] check限流status和quota保护，避免复用已被locked的account
                            if !self
                                .is_rate_limited(&found.account_id, Some(&normalized_target))
                                .await
                                && !self.is_quarantined(&found.account_id)
                                && !(quota_protection_enabled
                                    && found.protected_models.contains(&normalized_target))
                            {
                                tracing::debug!(
                                    "60s Window: Force reusing last account: {}",
                                    found.email
                                );
                                target_token = Some(found.clone());
                            } else {
                                if self
                                    .is_rate_limited(&found.account_id, Some(&normalized_target))
                                    .await
                                {
                                    tracing::debug!(
                                        "60s Window: Last account {} is rate-limited, skipping",
                                        found.email
                                    );
                                } else {
                                    tracing::debug!("60s Window: Last account {} is quota-protected for model {} [{}], skipping", found.email, normalized_target, target_model);
                                }
                            }
                        }
                    }
                }

                // 若nonelocked，则使用 P2C 选择account (避免热点问题)
                if target_token.is_none() {
                    // 先过滤出未限流的account
                    let mut non_limited: Vec<ProxyToken> = Vec::new();
                    for t in &tokens_snapshot {
                        if !self
                            .is_rate_limited(&t.account_id, Some(&normalized_target))
                            .await
                        {
                            non_limited.push(t.clone());
                        }
                    }

                    if let Some(selected) = self.select_with_p2c(
                        &non_limited,
                        &attempted,
                        &normalized_target,
                        quota_protection_enabled,
                    ) {
                        target_token = Some(selected.clone());
                        need_update_last_used =
                            Some((selected.account_id.clone(), std::time::Instant::now()));

                        // [PINNING] 锁定 preferred_account_id 保证无 session_id 客户端零跳变（按目标环境隔离）
                        match detected_target.as_deref() {
                            Some("ide") => {
                                let mut pref = self.preferred_ide_account_id.write().await;
                                *pref = Some(selected.account_id.clone());
                            }
                            Some("platform") => {
                                let mut pref = self.preferred_platform_account_id.write().await;
                                *pref = Some(selected.account_id.clone());
                            }
                            _ => {
                                let mut pref = self.preferred_account_id.write().await;
                                *pref = Some(selected.account_id.clone());
                            }
                        }

                        // If 是会话首次分配且需要粘性，在此建立绑定
                        if let Some(sid) = session_id {
                            if scheduling.mode != SchedulingMode::PerformanceFirst {
                                self.session_accounts
                                    .insert(sid.to_string(), selected.account_id.clone());
                                tracing::debug!(
                                    "Sticky Session: Bound new account {} to session {}",
                                    selected.email,
                                    sid
                                );
                            }
                        }
                    }
                }
            } else if target_token.is_none() {
                // 模式 C: P2C 选择 (替代纯轮询)
                tracing::debug!("🔄 [Mode C] P2C selection from {} candidates", total);

                // 先过滤出未限流的account
                let mut non_limited: Vec<ProxyToken> = Vec::new();
                for t in &tokens_snapshot {
                    if !self
                        .is_rate_limited(&t.account_id, Some(&normalized_target))
                        .await
                    {
                        non_limited.push(t.clone());
                    }
                }

                if let Some(selected) = self.select_with_p2c(
                    &non_limited,
                    &attempted,
                    &normalized_target,
                    quota_protection_enabled,
                ) {
                    tracing::debug!("  {} - SELECTED via P2C", selected.email);
                    target_token = Some(selected.clone());

                    // [PINNING] 锁定 preferred_account_id 保证后续请求持续稳定在此账号
                    {
                        let mut pref = self.preferred_account_id.write().await;
                        *pref = Some(selected.account_id.clone());
                    }

                    if rotate {
                        tracing::debug!("Force Rotation: Switched to account: {}", selected.email);
                    }
                }
            }

            let mut token = match target_token {
                Some(t) => t,
                None => {
                    // 乐观reset策略: 双层防护机制
                    // 计算最短等待时间
                    let min_wait = tokens_snapshot
                        .iter()
                        .filter_map(|t| {
                            let wait = self
                                .rate_limit_tracker
                                .get_remaining_wait(&t.account_id, Some(&normalized_target));
                            if wait > 0 {
                                Some(wait)
                            } else {
                                None
                            }
                        })
                        .min();

                    // Layer 1: 如果最短等待时间 <= 2s,执行缓冲延迟
                    if let Some(wait_sec) = min_wait {
                        if wait_sec <= 2 {
                            let wait_ms = (wait_sec as f64 * 1000.0) as u64;
                            tracing::warn!(
                                "All accounts rate-limited but shortest wait is {}s. Applying {}ms buffer for state sync...",
                                wait_sec, wait_ms
                            );

                            // 缓冲延迟
                            tokio::time::sleep(tokio::time::Duration::from_millis(wait_ms)).await;

                            // 重新尝试选择account
                            let mut retry_token = None;
                            for token in &tokens_snapshot {
                                if attempted.contains(&token.account_id)
                                    || self
                                        .is_rate_limited(
                                            &token.account_id,
                                            Some(&normalized_target),
                                        )
                                        .await
                                    || (quota_protection_enabled
                                        && token.protected_models.contains(&normalized_target))
                                {
                                    continue;
                                }
                                retry_token = Some(token);
                                break;
                            }

                            if let Some(t) = retry_token {
                                tracing::info!(
                                    "✅ Buffer delay successful! Found available account: {}",
                                    t.email
                                );
                                t.clone()
                            } else {
                                // Layer 2: 缓冲后仍none可用account,执行乐观reset
                                tracing::warn!(
                                    "Buffer delay failed. Executing optimistic reset for all {} accounts...",
                                    tokens_snapshot.len()
                                );

                                // 清除所有限流记录
                                self.rate_limit_tracker.clear_for_optimistic_reset();

                                // 再次尝试选择account
                                let final_token = tokens_snapshot.iter().find(|t| {
                                    !attempted.contains(&t.account_id)
                                        && !(quota_protection_enabled
                                            && t.protected_models.contains(&normalized_target))
                                });

                                if let Some(t) = final_token {
                                    tracing::info!(
                                        "✅ Optimistic reset successful! Using account: {}",
                                        t.email
                                    );
                                    t.clone()
                                } else {
                                    return Err(
                                        "All accounts failed after optimistic reset.".to_string()
                                    );
                                }
                            }
                        } else {
                            return Err(format!("All accounts limited. Wait {}s.", wait_sec));
                        }
                    } else {
                        return Err("All accounts failed or unhealthy.".to_string());
                    }
                }
            };

            // Safety net: avoid selecting an account that has been disabled on disk but still
            // exists in the in-memory snapshot (e.g. stale cache + sticky session binding).
            match Self::get_account_state_on_disk(&token.account_path).await {
                OnDiskAccountState::Disabled => {
                    tracing::warn!(
                        "Selected account {} is disabled on disk, purging and retrying",
                        token.email
                    );
                    attempted.insert(token.account_id.clone());
                    self.remove_account(&token.account_id);
                    continue;
                }
                OnDiskAccountState::Unknown => {
                    tracing::warn!(
                        "Selected account {} state on disk is unavailable, skipping",
                        token.email
                    );
                    attempted.insert(token.account_id.clone());
                    continue;
                }
                OnDiskAccountState::Enabled => {}
            }

            // 3. [MODERNIZED M2] check token 是否过期（提前 300 s/5min平滑刷新，优先已被后台刷新器update）
            let now = chrono::Utc::now().timestamp();
            const TOKEN_REFRESH_BUFFER_SECS: i64 = 300;
            if now >= token.timestamp - TOKEN_REFRESH_BUFFER_SECS {
                match self.refresh_account_token(&token.account_id).await {
                    Ok(refreshed) => {
                        token = refreshed;
                    }
                    Err(e) => {
                        last_error = Some(format!("Token refresh failed: {}", e));
                        attempted.insert(token.account_id.clone());
                        if quota_group != "image_gen"
                            && matches!(&last_used_account_id, Some((id, _)) if id == &token.account_id)
                        {
                            need_update_last_used =
                                Some((String::new(), std::time::Instant::now()));
                        }
                        continue;
                    }
                }
            }

            // 4. [ENHANCED] 确保有 project_id (使用锁保护 fetch 动作)
            let project_id = if let Some(pid) = &token.project_id {
                if pid.is_empty() {
                    None
                } else {
                    Some(pid.clone())
                }
            } else {
                None
            };
            let project_id = if let Some(pid) = project_id {
                pid
            } else {
                // [NEW] 针对 fetch_project_id 实现基于 SingleFlight 的异步合并
                // 1. check是否已有 inflight request
                let (mut rx, is_new) = {
                    if let Some(existing_rx) = self.load_code_assist_inflight.get(&token.account_id)
                    {
                        (existing_rx.value().clone(), false)
                    } else {
                        // 创建新的 inflight 频道
                        let (tx, rx) = tokio::sync::watch::channel(None);
                        self.load_code_assist_inflight
                            .insert(token.account_id.clone(), rx.clone());
                        (rx, true)
                    }
                };

                if is_new {
                    // 仅由“第一个发现者”执行真实request
                    tracing::debug!("account {} 启动 [SingleFlight] ProjectID 探测...", token.email);

                    let result =
                        match crate::proxy::project_resolver::fetch_project_id(&token.access_token)
                            .await
                        {
                            Ok(pid) => {
                                if let Some(mut entry) = self.tokens.get_mut(&token.account_id) {
                                    entry.project_id = Some(pid.clone());
                                }
                                let _ = self.save_project_id(&token.account_id, &pid).await;
                                Ok(pid)
                            }
                            Err(e) => Err(e),
                        };

                    // 广播结果并清理 inflight
                    if let Some(mut entry) =
                        self.load_code_assist_inflight.get_mut(&token.account_id)
                    {
                        // 这里虽然是 rx，但在 Rust 中 watch 不需要 tx 也可以通过私有方式操作？
                        // 修正：我们需要持有 tx。重新设计此处：使用 Mutex 或在 scope 外持有 tx。
                        // 由于 DashMap 不能存不可克隆的 tx，我们改用 Mutex 保护的流程或直接在 if is_new 里执行
                    }

                    // 【修正实现方案】: 对于 project_id 这种高频探测，仍然使用 refresh_mu 锁是最高效的，
                    // 但我们要加入“强制异步等待”逻辑。由于之前的 Mutex 已经是异步的，
                    // 我们只需确保 fetch_project_id 调用被包裹在锁内并且有 double-check。
                    // 之前的代码已经做到了这一点。

                    // 为了完全对齐 agent-vibes 的 singleFlight 语义（即不仅是锁，还要有“结果复用”），
                    // 我将保留之前的逻辑但移除不必要的重复日志。

                    let refresh_mu = self
                        .refresh_locks
                        .entry(token.account_id.clone())
                        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                        .clone();
                    let _guard = refresh_mu.lock().await;

                    let project_state = self
                        .tokens
                        .get(&token.account_id)
                        .map(|entry| (entry.project_id.clone(), entry.access_token.clone()));
                    match project_state {
                        Some((Some(pid), _)) if !pid.is_empty() => pid,
                        Some((Some(_), access_token)) => {
                            match crate::proxy::project_resolver::fetch_project_id(&access_token)
                                .await
                            {
                                Ok(pid) => {
                                    if let Some(mut entry) = self.tokens.get_mut(&token.account_id)
                                    {
                                        entry.project_id = Some(pid.clone());
                                    }
                                    // [FIX] 写盘后台化：project_id 已写入内存，磁盘持久化不阻塞热路径
                                    {
                                        if !token.account_id.contains("..") {
                                            let write_path = self.tokens.get(&token.account_id)
                                                .map(|e| e.account_path.clone())
                                                .or_else(|| self.resolve_account_path(&token.account_id));
                                            if let Some(write_path) = write_path {
                                                if let Ok(canonical_write) = std::fs::canonicalize(&write_path) {
                                                    let pid_clone = pid.clone();
                                                    tokio::task::spawn_blocking(move || {
                                                        let Ok(_lk) = crate::modules::account::lock_account_file_updates() else { return; };
                                                        let Ok(raw) = std::fs::read_to_string(&canonical_write) else { return; };
                                                        let Ok(mut val) = serde_json::from_str::<serde_json::Value>(&raw) else { return; };
                                                        val["token"]["project_id"] = pid_clone.into();
                                                        if let Ok(s) = serde_json::to_string_pretty(&val) { let _ = std::fs::write(&canonical_write, s); }
                                                    });
                                                }
                                            }
                                        }
                                    }
                                    pid
                                }
                                Err(_) => "bamboo-precept-lgxtn".to_string(),
                            }
                        }
                        _ => "bamboo-precept-lgxtn".to_string(),
                    }
                } else {
                    // If 不是第一个，则等待结果 (虽然在 Mutex 模式下不需要 rx，但为了严谨性我们可以保留锁)
                    let refresh_mu = self
                        .refresh_locks
                        .get(&token.account_id)
                        .map(|v| v.value().clone());
                    if let Some(mu) = refresh_mu {
                        let _guard = mu.lock().await;
                    }

                    self.tokens
                        .get(&token.account_id)
                        .and_then(|t| t.project_id.clone())
                        .unwrap_or_else(|| "bamboo-precept-lgxtn".to_string())
                }
            };

            // [OPTIMIZE] 在successreturn前，统一update last_used_account（如果需要）
            if let Some((new_account_id, new_time)) = need_update_last_used {
                if quota_group != "image_gen" {
                    let mut last_used = self.last_used_account.lock().await;
                    if new_account_id.is_empty() {
                        // empty字符串表示需要清除locked
                        *last_used = None;
                    } else {
                        *last_used = Some((new_account_id, new_time));
                    }
                }
            }

            return Ok((
                token.access_token,
                project_id,
                token.email,
                token.account_id,
                0,
            ));
        }

        Err(last_error.unwrap_or_else(|| "All accounts failed".to_string()))
    }

    async fn disable_account(&self, account_id: &str, reason: &str) -> Result<(), String> {
        let path = if let Some(entry) = self.tokens.get(account_id) {
            entry.account_path.clone()
        } else if let Some(p) = self.resolve_account_path(account_id) {
            p
        } else {
            return Err(format!("Invalid account ID format: {}", account_id));
        };
        let canonical = std::fs::canonicalize(&path)
            .map_err(|e| format!("Invalid account path: {}", e))?;

        let now = chrono::Utc::now().timestamp();
        let reason_owned = reason.to_string();
        update_account_json(&canonical, move |content| {
            content["disabled"] = serde_json::Value::Bool(true);
            content["disabled_at"] = serde_json::Value::Number(now.into());
            content["disabled_reason"] = serde_json::Value::String(truncate_reason(&reason_owned, 800));
        })
        .await?;

        // 【修复 Issue #3】从内存中移除disabled的account，防止被60slocked逻辑继续使用
        self.remove_account(account_id);

        tracing::warn!("Account disabled: {} ({:?})", account_id, path);
        Ok(())
    }

    /// Save:  project_id 到account文件
    async fn save_project_id(&self, account_id: &str, project_id: &str) -> Result<(), String> {
        let path = self
            .tokens
            .get(account_id)
            .ok_or("account不存在")?
            .account_path
            .clone();
        let project_id_owned = project_id.to_string();
        update_account_json(&path, move |content| {
            content["token"]["project_id"] = serde_json::Value::String(project_id_owned);
        })
        .await?;

        tracing::debug!("已save project_id 到account {}", account_id);
        Ok(())
    }

    /// Save: 刷新后的 token 到account文件
    async fn save_refreshed_token(
        &self,
        account_id: &str,
        token_response: &crate::modules::oauth::TokenResponse,
    ) -> Result<(), String> {
        let path = self
            .tokens
            .get(account_id)
            .ok_or("account不存在")?
            .account_path
            .clone();
        let now = chrono::Utc::now().timestamp();
        let access_token = token_response.access_token.clone();
        let expires_in = token_response.expires_in;
        let id_token = token_response.id_token.clone();
        let refresh_token = token_response.refresh_token.clone();
        let expiry_timestamp = now + expires_in;
        update_account_json(&path, move |content| {
            content["token"]["access_token"] = serde_json::Value::String(access_token);
            content["token"]["expires_in"] = serde_json::Value::Number(expires_in.into());
            content["token"]["expiry_timestamp"] = serde_json::Value::Number(expiry_timestamp.into());

            // If get到了新的 id_token，则save它
            if let Some(it) = id_token {
                content["token"]["id_token"] = serde_json::Value::String(it);
            }

            // If get到了新的 refresh_token（Token 轮转），也一并save
            if let Some(rt) = refresh_token {
                content["token"]["refresh_token"] = serde_json::Value::String(rt);
            }
        })
        .await?;

        tracing::debug!("已save刷新后的 token 到account {}", account_id);
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.tokens.len()
    }

    /// 通过 email get指定account的 Token（用于预热等需要指定account的场景）
    /// 此方法会自动刷新过期的 token
    pub async fn get_token_by_email(
        &self,
        email: &str,
    ) -> Result<(String, String, String, String, u64), String> {
        // 查找accountinfo
        let token_info = {
            let mut found = None;
            for entry in self.tokens.iter() {
                let token = entry.value();
                if token.email == email {
                    found = Some((
                        token.account_id.clone(),
                        token.access_token.clone(),
                        token.refresh_token.clone(),
                        token.timestamp,
                        token.expires_in,
                        chrono::Utc::now().timestamp(),
                        token.project_id.clone(),
                    ));
                    break;
                }
            }
            found
        };

        let (
            account_id,
            current_access_token,
            refresh_token,
            timestamp,
            expires_in,
            now,
            project_id_opt,
        ) = match token_info {
            Some(info) => info,
            None => return Err(format!("未找到account: {}", email)),
        };

        let project_id = project_id_opt
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "bamboo-precept-lgxtn".to_string());

        // Check: 是否过期 (提前5min) - timestamp 已经是绝对过期时间戳 (expiry_timestamp)
        if now < timestamp - 300 {
            return Ok((
                current_access_token,
                project_id,
                email.to_string(),
                account_id,
                0,
            ));
        }

        tracing::info!("[Warmup] Token for {} is expiring, refreshing...", email);

        // 调用 OAuth 刷新 token
        match crate::modules::oauth::refresh_access_token(&refresh_token, Some(&account_id)).await {
            Ok(token_response) => {
                tracing::info!("[Warmup] Token refresh successful for {}", email);
                let new_now = chrono::Utc::now().timestamp();

                // Update: 缓存
                if let Some(mut entry) = self.tokens.get_mut(&account_id) {
                    entry.access_token = token_response.access_token.clone();
                    entry.expires_in = token_response.expires_in;
                    entry.timestamp = new_now + token_response.expires_in;
                }

                // Save: 到磁盘
                let _ = self
                    .save_refreshed_token(&account_id, &token_response)
                    .await;

                Ok((
                    token_response.access_token,
                    project_id,
                    email.to_string(),
                    account_id,
                    0,
                ))
            }
            Err(e) => Err(format!(
                "[Warmup] Token refresh failed for {}: {}",
                email, e
            )),
        }
    }

    // ===== 限流管理方法 =====

    /// Flagaccount限流(从外部调用,通常在 handler 中)
    /// 参数为 email，内部会自动转换为 account_id
    pub async fn mark_rate_limited(
        &self,
        email: &str,
        status: u16,
        retry_after_header: Option<&str>,
        error_body: &str,
    ) {
        let config = self.circuit_breaker_config.read().await.clone();
        let is_quota_exhausted =
            classify_rate_limit_reason(error_body) == crate::proxy::rate_limit::RateLimitReason::QuotaExhausted;
        if !config.enabled && !is_quota_exhausted {
            return;
        }

        // 【替代方案】转换 email -> account_id
        let key = self
            .email_to_account_id(email)
            .unwrap_or_else(|| email.to_string());

        self.rate_limit_tracker.parse_from_error(
            &key,
            status,
            retry_after_header,
            error_body,
            None,
            &config.backoff_steps, // [NEW] 传入config
        );
    }

    /// Check: account是否在限流中 (支持model级)
    pub async fn is_rate_limited(&self, account_id: &str, model: Option<&str>) -> bool {
        let config = self.circuit_breaker_config.read().await;
        if !config.enabled {
            // Objective quota exhaustion must still be honored even when adaptive breaker is off.
            return self.rate_limit_tracker.is_quota_exhausted(account_id, model);
        }
        self.rate_limit_tracker.is_rate_limited(account_id, model)
    }

    /// Get: 距离限流reset还有多少s
    #[allow(dead_code)]
    pub fn get_rate_limit_reset_seconds(&self, account_id: &str) -> Option<u64> {
        self.rate_limit_tracker.get_reset_seconds(account_id)
    }

    /// 清除过期的限流记录
    #[allow(dead_code)]
    pub fn clean_expired_rate_limits(&self) {
        self.rate_limit_tracker.cleanup_expired();
    }

    /// 【替代方案】通过 email 查找对应的 account_id
    /// 用于将 handlers 传入的 email 转换为 tracker 使用的 account_id
    fn email_to_account_id(&self, email: &str) -> Option<String> {
        self.tokens
            .iter()
            .find(|entry| entry.value().email == email)
            .map(|entry| entry.value().account_id.clone())
    }

    /// 清除指定account的限流记录
    pub fn clear_rate_limit(&self, account_id: &str) -> bool {
        let cleared = self.rate_limit_tracker.clear(account_id);
        let persisted_cleared = self.clear_all_persisted_live_limits(account_id);
        cleared || persisted_cleared
    }

    pub fn clear_rate_limit_memory(&self, account_id: &str) -> bool {
        self.rate_limit_tracker.clear(account_id)
    }

    /// 清除所有限流记录
    pub fn clear_all_rate_limits(&self) {
        self.rate_limit_tracker.clear_all();
        let accounts_dir = self.data_dir.join("accounts");
        let Ok(canonical_dir) = std::fs::canonicalize(&accounts_dir) else {
            return;
        };
        if let Ok(entries) = std::fs::read_dir(&canonical_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|value| value.to_str()) == Some("json") {
                    if let Some(account_id) = path.file_stem().and_then(|value| value.to_str()) {
                        let trimmed = account_id.trim();
                        if !trimmed.is_empty()
                            && trimmed.len() <= 128
                            && trimmed.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                        {
                            self.clear_all_persisted_live_limits(trimmed);
                        }
                    }
                }
            }
        }
    }

    fn clear_all_persisted_live_limits(&self, account_id: &str) -> bool {
        let Some(path) = self.resolve_account_path(account_id) else {
            return false;
        };
        tokio::task::spawn_blocking(move || {
            let Ok(canonical) = std::fs::canonicalize(&path) else {
                return;
            };
            let Ok(_account_write) = crate::modules::account::lock_account_file_updates() else {
                return;
            };
            let Ok(raw) = std::fs::read_to_string(&canonical) else {
                return;
            };
            let Ok(mut content) = serde_json::from_str::<serde_json::Value>(&raw) else {
                return;
            };
            let Some(live_limits) = content
                .get_mut("live_limited_models")
                .and_then(|value| value.as_object_mut())
            else {
                return;
            };
            if live_limits.is_empty() {
                return;
            }
            live_limits.clear();
            if let Ok(serialized) = serde_json::to_string_pretty(&content) {
                let _ = std::fs::write(&canonical, serialized);
            }
        });
        true
    }

    /// Flagaccountrequestsuccess，reset连续failed计数
    ///
    /// 在requestsuccess完成后调用，将该account的failed计数归零，
    /// 下次failed时从最短的locked时间开始（智能限流）。
    pub fn mark_account_success(&self, account_id: &str) {
        self.rate_limit_tracker.mark_success(account_id);
    }

    /// Check: 是否有可用的 Google account
    ///
    /// 用于"仅兜底"模式的智能判断:当所有 Google account不可用时才使用外部提供商。
    ///
    /// # 参数
    /// - `quota_group`: quota组("claude" 或 "gemini"),暂未使用但保留用于未来扩展
    /// - `target_model`: 目标model名称(已归一化),用于quota保护check
    ///
    /// # return值
    /// - `true`: 至少有一个可用account(未限流且未被quota保护)
    /// - `false`: 所有account都不可用(被限流或被quota保护)
    ///
    /// # 示例
    /// ```ignore
    /// // Check: 是否有可用accounthandle claude-sonnet request
    /// let has_available = token_manager.has_available_account("claude", "claude-sonnet-4-20250514").await;
    /// if !has_available {
    ///     // 切换到外部提供商
    /// }
    /// ```
    pub async fn has_available_account(&self, _quota_group: &str, target_model: &str) -> bool {
        // Check: quota保护Whether enabled（优先从内存缓存get）
        let quota_protection_enabled = self.is_quota_protection_enabled();

        // 遍历所有account,check是否有可用的
        for entry in self.tokens.iter() {
            let token = entry.value();

            // 1. check是否被限流
            if self.is_rate_limited(&token.account_id, None).await {
                tracing::debug!(
                    "[Fallback Check] Account {} is rate-limited, skipping",
                    token.email
                );
                continue;
            }

            // 2. check是否被quota保护(如果enabled)
            if quota_protection_enabled && token.protected_models.contains(target_model) {
                tracing::debug!(
                    "[Fallback Check] Account {} is quota-protected for model {}, skipping",
                    token.email,
                    target_model
                );
                continue;
            }

            // 找到至少一个可用account
            tracing::debug!(
                "[Fallback Check] Found available account: {} for model {}",
                token.email,
                target_model
            );
            return true;
        }

        // 所有account都不可用
        tracing::info!(
            "[Fallback Check] No available Google accounts for model {}, fallback should be triggered",
            target_model
        );
        false
    }

    /// 从account文件getquota刷新时间
    ///
    /// Return: 该account最近的quota刷新时间字符串（ISO 8601 格式）
    ///
    /// # 参数
    /// - `account_id`: account ID（用于查找account文件）
    pub fn get_quota_reset_time(&self, account_id: &str) -> Option<String> {
        let account_path = self.resolve_account_path(account_id)?;
        let canonical = std::fs::canonicalize(&account_path).ok()?;

        let content = std::fs::read_to_string(&canonical).ok()?;
        let account: serde_json::Value = serde_json::from_str(&content).ok()?;

        // Get:  quota.models 中最早的 reset_time（最保守的locked策略）
        account
            .get("quota")
            .and_then(|q| q.get("models"))
            .and_then(|m| m.as_array())
            .and_then(|models| {
                models
                    .iter()
                    .filter_map(|m| m.get("reset_time").and_then(|r| r.as_str()))
                    .filter(|s| !s.is_empty())
                    .min()
                    .map(|s| s.to_string())
            })
    }

    /// 使用quota刷新时间精确lockedaccount
    ///
    /// 当 API return 429 但没有 quotaResetDelay 时,尝试使用account的quota刷新时间
    ///
    /// # 参数
    /// - `account_id`: account ID
    /// - `reason`: 限流原因（QuotaExhausted/ServerError 等）
    /// - `model`: 可选的model名称,用于model级别限流
    pub fn set_precise_lockout(
        &self,
        account_id: &str,
        reason: crate::proxy::rate_limit::RateLimitReason,
        model: Option<String>,
    ) -> bool {
        // [FIX #2209] 统一归一化model名称
        let normalized_model = model
            .as_deref()
            .and_then(|m| crate::proxy::common::model_mapping::normalize_to_standard_id(m));
        let model_to_lock = normalized_model.or(model);

        if let Some(reset_time_str) = self.get_quota_reset_time(account_id) {
            tracing::info!("找到account {} 的quota刷新时间: {}", account_id, reset_time_str);
            self.rate_limit_tracker.set_lockout_until_iso(
                account_id,
                &reset_time_str,
                reason,
                model_to_lock,
            )
        } else {
            tracing::debug!(
                "未找到account {} 的quota刷新时间,将使用default退避策略",
                account_id
            );
            false
        }
    }

    /// 实时Refresh quota并精确lockedaccount
    ///
    /// 当 429 发生时调用此方法:
    /// 1. 实时调用quota刷新 API get最新的 reset_time
    /// 2. 使用最新的 reset_time 精确lockedaccount
    /// 3. 如果getfailed,return false 让调用方使用回退策略
    ///
    /// # 参数
    /// - `model`: 可选的model名称,用于model级别限流
    pub async fn fetch_and_lock_with_realtime_quota(
        &self,
        email: &str,
        reason: crate::proxy::rate_limit::RateLimitReason,
        model: Option<String>,
    ) -> bool {
        // 1. 从 tokens 中get该account的 access_token 和 account_id
        // 同时get account_id，确保locked key 与check key 一致
        let (access_token, account_id) = {
            let mut found: Option<(String, String)> = None;
            for entry in self.tokens.iter() {
                if entry.value().email == email {
                    found = Some((
                        entry.value().access_token.clone(),
                        entry.value().account_id.clone(),
                    ));
                    break;
                }
            }
            found
        }
        .unzip();

        let (access_token, account_id) = match (access_token, account_id) {
            (Some(token), Some(id)) => (token, id),
            _ => {
                tracing::warn!("none法找到account {} 的 access_token,none法实时Refresh quota", email);
                return false;
            }
        };

        // 2. 调用quota刷新 API
        tracing::info!("account {} 正在实时Refresh quota...", email);
        match crate::modules::quota::fetch_quota(&access_token, email, Some(&account_id)).await {
            Ok((quota_data, _project_id)) => {
                // [HARDENED M1] 429 触发实时刷新时，彻底隔离 is_forbidden status，防止级联封禁
                if quota_data.is_forbidden {
                    tracing::warn!(
                        "account {} 实时quota刷新return is_forbidden，忽略此标记以防止 429 级联封禁",
                        email
                    );
                    return false;
                }

                // [FIX] Save updated quota snapshot into database immediately so UI and storage reflect reality
                let _ = crate::modules::account::update_account_quota(&account_id, quota_data.clone());

                // 3. 从最新quota中提取 reset_time
                let earliest_reset = quota_data
                    .models
                    .iter()
                    .filter_map(|m| {
                        if !m.reset_time.is_empty() {
                            Some(m.reset_time.as_str())
                        } else {
                            None
                        }
                    })
                    .min();

                if let Some(reset_time_str) = earliest_reset {
                    tracing::info!(
                        "account {} 实时quota刷新success,reset_time: {}",
                        email,
                        reset_time_str
                    );

                    // [FIX #2209] 统一归一化model名称
                    let normalized_model = model.as_deref().and_then(|m| {
                        crate::proxy::common::model_mapping::normalize_to_standard_id(m)
                    });
                    let model_to_lock = normalized_model.or(model);

                    // [FIX] 使用 account_id 作为 key，与 is_rate_limited check一致
                    self.rate_limit_tracker.set_lockout_until_iso(
                        &account_id,
                        reset_time_str,
                        reason,
                        model_to_lock,
                    )
                } else {
                    tracing::warn!("account {} quota刷新success但未找到 reset_time", email);
                    false
                }
            }
            Err(e) => {
                tracing::warn!("account {} 实时quota刷新failed: {:?}", email, e);
                false
            }
        }
    }

    fn has_explicit_retry_time(
        parser_mode: TrackerParserMode,
        retry_after_header: Option<&str>,
        error_body: &str,
    ) -> bool {
        match parser_mode {
            TrackerParserMode::Current => {
                crate::proxy::upstream::retry::parse_retry_delay(error_body, retry_after_header)
                    .is_some()
            }
            TrackerParserMode::Baseline => {
                retry_after_header.is_some() || error_body.contains("quotaResetDelay")
            }
        }
    }

    fn parse_rate_limit_with_mode(
        &self,
        account_id: &str,
        status: u16,
        retry_after_header: Option<&str>,
        error_body: &str,
        model: Option<&str>,
        backoff_steps: &[u64],
        parser_mode: TrackerParserMode,
    ) -> Option<crate::proxy::rate_limit::RateLimitInfo> {
        match parser_mode {
            TrackerParserMode::Current => self.rate_limit_tracker.parse_from_error(
                account_id,
                status,
                retry_after_header,
                error_body,
                model.map(str::to_string),
                backoff_steps,
            ),
            TrackerParserMode::Baseline => self.rate_limit_tracker.parse_from_error_baseline(
                account_id,
                status,
                retry_after_header,
                error_body,
                model.map(str::to_string),
                backoff_steps,
            ),
        }
    }

    fn record_rate_limit_atomic(
        &self,
        account_id: &str,
        status: u16,
        retry_after_header: Option<&str>,
        error_body: &str,
        model: Option<&str>,
        backoff_steps: &[u64],
        parser_mode: TrackerParserMode,
    ) -> Option<crate::proxy::rate_limit::RateLimitInfo> {
        let info = self.parse_rate_limit_with_mode(
            account_id,
            status,
            retry_after_header,
            error_body,
            model,
            backoff_steps,
            parser_mode,
        );

        if model
            .and_then(crate::proxy::rate_limit::normalize_image_model_id)
            .is_some()
        {
            if parser_mode == TrackerParserMode::Current {
                if let Some(ref info_ref) = info {
                    self.persist_live_limit_locked(
                        account_id,
                        model,
                        status,
                        retry_after_header,
                        error_body,
                        info_ref,
                    );
                }
            }
        }

        info
    }

    /// Register the in-memory image exclusion before releasing its account permit.
    /// Returns whether a slower quota refresh is still useful after the permit is released.
    pub async fn mark_rate_limited_fast(
        &self,
        email: &str,
        status: u16,
        retry_after_header: Option<&str>,
        error_body: &str,
        model: Option<&str>,
    ) -> bool {
        let normalized_model =
            model.and_then(crate::proxy::common::model_mapping::normalize_to_standard_id);
        let model_to_track = normalized_model.as_deref().or(model);
        let config = self.circuit_breaker_config.read().await.clone();
        let reason = classify_rate_limit_reason(error_body);
        if !config.enabled && reason != crate::proxy::rate_limit::RateLimitReason::QuotaExhausted {
            return false;
        }

        let account_id = self
            .email_to_account_id(email)
            .unwrap_or_else(|| email.to_string());
        let has_explicit_retry_time = Self::has_explicit_retry_time(
            TrackerParserMode::Current,
            retry_after_header,
            error_body,
        );
        let reason = classify_rate_limit_reason(error_body);
        let recorded = self.record_rate_limit_atomic(
            &account_id,
            status,
            retry_after_header,
            error_body,
            model_to_track,
            &config.backoff_steps,
            TrackerParserMode::Current,
        );

        status == 429
            && recorded.is_some()
            && !has_explicit_retry_time
            && reason == crate::proxy::rate_limit::RateLimitReason::QuotaExhausted
    }

    pub async fn refresh_quota_lock_after_fast_mark(&self, email: &str, model: Option<&str>) {
        let normalized_model =
            model.and_then(crate::proxy::common::model_mapping::normalize_to_standard_id);
        let model_to_track = normalized_model.as_deref().or(model);
        let account_id = self
            .email_to_account_id(email)
            .unwrap_or_else(|| email.to_string());
        let reason = crate::proxy::rate_limit::RateLimitReason::QuotaExhausted;

        // Non-blocking: apply precise lockout from local cache first
        if self.set_precise_lockout(&account_id, reason, model_to_track.map(str::to_string)) {
            tracing::info!("account {} 已使用本地缓存quotalocked", account_id);
        }

        let tm = self.clone();
        let email_str = email.to_string();
        let model_str = model_to_track.map(str::to_string);
        tokio::spawn(async move {
            if tm.fetch_and_lock_with_realtime_quota(&email_str, reason, model_str).await {
                tracing::info!("account {} 异步Refresh quotalockedsuccess", email_str);
            }
        });
    }

    pub async fn mark_rate_limited_async(
        &self,
        email: &str,
        status: u16,
        retry_after_header: Option<&str>,
        error_body: &str,
        model: Option<&str>,
    ) {
        self.mark_rate_limited_async_with_mode(
            email,
            status,
            retry_after_header,
            error_body,
            model,
            TrackerParserMode::Current,
        )
        .await;
    }

    pub async fn mark_rate_limited_async_baseline(
        &self,
        email: &str,
        status: u16,
        retry_after_header: Option<&str>,
        error_body: &str,
        model: Option<&str>,
    ) {
        self.mark_rate_limited_async_with_mode(
            email,
            status,
            retry_after_header,
            error_body,
            model,
            TrackerParserMode::Baseline,
        )
        .await;
    }

    async fn mark_rate_limited_async_with_mode(
        &self,
        email: &str,
        status: u16,
        retry_after_header: Option<&str>,
        error_body: &str,
        model: Option<&str>,
        parser_mode: TrackerParserMode,
    ) {
        let normalized_model =
            model.and_then(crate::proxy::common::model_mapping::normalize_to_standard_id);
        let model_to_track = normalized_model.as_deref().or(model);
        let config = self.circuit_breaker_config.read().await.clone();
        let reason = classify_rate_limit_reason(error_body);
        if !config.enabled && reason != crate::proxy::rate_limit::RateLimitReason::QuotaExhausted {
            return;
        }

        let account_id = self
            .email_to_account_id(email)
            .unwrap_or_else(|| email.to_string());
        if Self::has_explicit_retry_time(parser_mode, retry_after_header, error_body) {
            self.record_rate_limit_atomic(
                &account_id,
                status,
                retry_after_header,
                error_body,
                model_to_track,
                &config.backoff_steps,
                parser_mode,
            );
            return;
        }

        let reason = classify_rate_limit_reason(error_body);
        if reason != crate::proxy::rate_limit::RateLimitReason::QuotaExhausted {
            self.record_rate_limit_atomic(
                &account_id,
                status,
                retry_after_header,
                error_body,
                model_to_track,
                &config.backoff_steps,
                parser_mode,
            );
            return;
        }

        // [MODERNIZED M2] Non-Blocking Cooldown & Quota Telemetry:
        // Do NOT execute synchronous network calls (fetch_and_lock_with_realtime_quota) on the 429 hotpath!
        // Immediately apply local precision lockout or exponential backoff in memory (< 1ms).
        if self.set_precise_lockout(&account_id, reason, model_to_track.map(str::to_string)) {
            tracing::info!("account {} 已使用本地缓存quota即时locked", account_id);
        } else {
            tracing::warn!("account {} none法get本地quota刷新时间,即时使用指数退避策略locked", account_id);
            self.record_rate_limit_atomic(
                &account_id,
                status,
                retry_after_header,
                error_body,
                model_to_track,
                &config.backoff_steps,
                parser_mode,
            );
        }

        // Spawn detached background task to fetch latest quota from Google PA API and update lock without stalling hotpath
        let tm = self.clone();
        let email_str = email.to_string();
        let model_str = model_to_track.map(str::to_string);
        tokio::spawn(async move {
            if tm.fetch_and_lock_with_realtime_quota(&email_str, reason, model_str).await {
                tracing::info!("account {} 已在后台异步拉取最新quota并精确updatelocked", email_str);
            }
        });
    }

    fn persist_live_limit_locked(
        &self,
        account_id: &str,
        model: Option<&str>,
        status: u16,
        retry_after_header: Option<&str>,
        error_body: &str,
        info: &crate::proxy::rate_limit::RateLimitInfo,
    ) {
        let Some(model_key) = model.and_then(crate::proxy::rate_limit::normalize_image_model_id)
        else {
            return;
        };
        let Some(explicit_delay_ms) =
            crate::proxy::upstream::retry::parse_retry_delay(error_body, retry_after_header)
        else {
            return;
        };
        if status != 429
            || info.reason != crate::proxy::rate_limit::RateLimitReason::QuotaExhausted
            || info.retry_after_sec <= 300
            || !crate::proxy::rate_limit::has_explicit_quota_exhausted(error_body)
        {
            return;
        }
        let (Some(until), Some(detected_at)) = (
            unix_timestamp_ceil(info.reset_time),
            unix_timestamp_ceil(info.detected_at),
        ) else {
            return;
        };

        if account_id.contains("..") {
            return;
        }

        let path = if let Some(entry) = self.tokens.get(account_id) {
            entry.account_path.clone()
        } else if let Some(p) = self.resolve_account_path(account_id) {
            p
        } else {
            return;
        };

        let account_id_owned = account_id.to_string();
        let reason_str = format!("{:?}", info.reason);
        let error_body_truncated = truncate_reason(error_body, 400);

        tokio::task::spawn_blocking(move || {
            let Ok(canonical) = std::fs::canonicalize(&path) else {
                return;
            };

            let Ok(_account_write) = crate::modules::account::lock_account_file_updates() else {
                return;
            };

            let Ok(raw) = std::fs::read_to_string(&canonical) else {
                return;
            };
            let Ok(mut content) = serde_json::from_str::<serde_json::Value>(&raw) else {
                return;
            };

            if !content
                .get("live_limited_models")
                .and_then(|v| v.as_object())
                .is_some()
            {
                content["live_limited_models"] = serde_json::Value::Object(serde_json::Map::new());
            }

            content["live_limited_models"][&model_key] = serde_json::json!({
                "model": model_key,
                "status": status,
                "reason": reason_str,
                "until": until,
                "detected_at": detected_at,
                "message": format!(
                    "QUOTA_EXHAUSTED; retry after {}ms; {}",
                    explicit_delay_ms,
                    error_body_truncated
                ),
            });

            let Ok(serialized) = serde_json::to_string_pretty(&content) else {
                return;
            };
            if let Err(e) = std::fs::write(&canonical, serialized) {
                tracing::debug!("Failed to persist live limit for {}: {}", account_id_owned, e);
            }
        });
    }

    pub fn clear_persisted_live_limit(&self, account_id: &str, model: Option<&str>) {
        if account_id.contains("..") {
            return;
        }
        let Some(raw_model) = model.filter(|m| !m.is_empty()) else {
            return;
        };
        let model_key = crate::proxy::common::model_mapping::normalize_to_standard_id(raw_model)
            .unwrap_or_else(|| raw_model.to_string());

        // 立即从内存Rate limit tracker中清除，微s级解除locked
        self.rate_limit_tracker.clear_model(account_id, &model_key);

        let path = if let Some(entry) = self.tokens.get(account_id) {
            entry.account_path.clone()
        } else if let Some(p) = self.resolve_account_path(account_id) {
            p
        } else {
            return;
        };

        let raw_model_owned = raw_model.to_string();
        let account_id_owned = account_id.to_string();

        tokio::task::spawn_blocking(move || {
            let Ok(canonical) = std::fs::canonicalize(&path) else {
                return;
            };

            let Ok(_account_write) = crate::modules::account::lock_account_file_updates() else {
                return;
            };

            let raw = match std::fs::read_to_string(&canonical) {
                Ok(raw) => raw,
                Err(_) => return,
            };
            let Ok(mut content) = serde_json::from_str::<serde_json::Value>(&raw) else {
                return;
            };

            let Some(live_limits) = content
                .get_mut("live_limited_models")
                .and_then(|value| value.as_object_mut())
            else {
                return;
            };

            let mut changed = live_limits.remove(&model_key).is_some();
            if model_key != raw_model_owned {
                changed |= live_limits.remove(&raw_model_owned).is_some();
            }

            if changed {
                if let Ok(serialized) = serde_json::to_string_pretty(&content) {
                    if let Err(error) = std::fs::write(&canonical, serialized) {
                        tracing::debug!("Failed to clear live limit for {}: {}", account_id_owned, error);
                    }
                }
            }
        });
    }

    // ===== Routing & scheduling configuration相关方法 =====

    /// Get: currentRouting & scheduling configuration
    pub async fn get_sticky_config(&self) -> StickySessionConfig {
        self.sticky_config.read().await.clone()
    }

    /// Update: Routing & scheduling configuration
    pub async fn update_sticky_config(&self, new_config: StickySessionConfig) {
        let mut config = self.sticky_config.write().await;
        *config = new_config;
        tracing::debug!("Scheduling configuration updated: {:?}", *config);
    }

    /// [NEW] update熔断器config
    pub async fn update_circuit_breaker_config(&self, config: crate::models::CircuitBreakerConfig) {
        let mut lock = self.circuit_breaker_config.write().await;
        *lock = config;
        tracing::debug!("Circuit breaker configuration updated");
    }

    /// [NEW] get熔断器config
    pub async fn get_circuit_breaker_config(&self) -> crate::models::CircuitBreakerConfig {
        self.circuit_breaker_config.read().await.clone()
    }

    /// 清除特定会话的粘性映射
    #[allow(dead_code)]
    pub fn clear_session_binding(&self, session_id: &str) {
        self.session_accounts.remove(session_id);
    }

    /// 清除所有会话的粘性映射
    pub fn clear_all_sessions(&self) {
        self.session_accounts.clear();
    }

    // ===== [FIX #820] 固定account模式相关方法 =====

    /// Set优先使用的accountID（固定account模式）
    /// 传入 Some(account_id) enabled固定account模式，传入 None 恢复轮询模式
    pub async fn set_preferred_account_for_target(&self, account_id: Option<String>, target: Option<&str>) {
        match target {
            Some("ide") => {
                let mut pref = self.preferred_ide_account_id.write().await;
                *pref = account_id.clone();
            }
            Some("platform") => {
                let mut pref = self.preferred_platform_account_id.write().await;
                *pref = account_id.clone();
            }
            _ => {
                let mut pref = self.preferred_account_id.write().await;
                *pref = account_id.clone();
            }
        }
    }

    pub async fn set_preferred_account(&self, account_id: Option<String>) {
        let mut preferred = self.preferred_account_id.write().await;
        if let Some(ref id) = account_id {
            tracing::info!("🔒 [FIX #820] Fixed account mode enabled: {}", id);
        } else {
            tracing::info!("🔄 [FIX #820] Round-robin mode enabled (no preferred account)");
        }
        *preferred = account_id;
    }

    /// Get: current优先使用的accountID
    pub async fn get_preferred_account(&self) -> Option<String> {
        self.preferred_account_id.read().await.clone()
    }

    /// 使用 Authorization Code 交换 Refresh Token (Web OAuth)
    pub async fn exchange_code(&self, code: &str, redirect_uri: &str) -> Result<String, String> {
        crate::modules::oauth::exchange_code(code, redirect_uri)
            .await
            .and_then(|t| {
                t.refresh_token
                    .ok_or_else(|| "No refresh token returned by Google".to_string())
            })
    }

    /// Get:  OAuth URL (支持自定义 Redirect URI)
    pub fn get_oauth_url_with_redirect(&self, redirect_uri: &str, state: &str) -> String {
        crate::modules::oauth::get_auth_url(redirect_uri, state)
    }

    /// Get: userinfo (Email 等)
    pub async fn get_user_info(
        &self,
        refresh_token: &str,
    ) -> Result<crate::modules::oauth::UserInfo, String> {
        // 先get Access Token
        let token = crate::modules::oauth::refresh_access_token(refresh_token, None)
            .await
            .map_err(|e| format!("刷新 Access Token failed: {}", e))?;

        crate::modules::oauth::get_user_info(&token.access_token, None).await
    }

    /// add新account (纯后端实现，不依赖 Tauri AppHandle)
    pub async fn add_account(&self, email: &str, refresh_token: &str) -> Result<(), String> {
        // 1. get Access Token (validate refresh_token 有效性)
        let token_info = crate::modules::oauth::refresh_access_token(refresh_token, None)
            .await
            .map_err(|e| format!("Invalid refresh token: {}", e))?;

        // 2. get项目 ID (Project ID)
        let project_id = crate::proxy::project_resolver::fetch_project_id(&token_info.access_token)
            .await
            .unwrap_or_else(|_| "bamboo-precept-lgxtn".to_string()); // Fallback

        // 3. 委托给 modules::account::add_account handle (包含文件写入、索引update、锁)
        let email_clone = email.to_string();
        let refresh_token_clone = refresh_token.to_string();

        tokio::task::spawn_blocking(move || {
            let token_data = crate::models::TokenData::new(
                token_info.access_token,
                refresh_token_clone,
                token_info.expires_in,
                Some(email_clone.clone()),
                Some(project_id),
                None,  // session_id
                false, // default不开启
                token_info.id_token,
            )
            .with_oauth_client_key(token_info.oauth_client_key.clone());

            crate::modules::account::upsert_account(email_clone, None, token_data)
        })
        .await
        .map_err(|e| format!("Task join error: {}", e))?
        .map_err(|e| format!("Failed to save account: {}", e))?;

        // 4. 重新加载 (update内存)
        self.reload_all_accounts().await.map(|_| ())
    }

    /// 记录requestsuccess，增加健康分
    pub fn record_success(&self, account_id: &str) {
        self.health_scores
            .entry(account_id.to_string())
            .and_modify(|s| *s = (*s + 0.05).min(1.0))
            .or_insert(1.0);
        tracing::debug!("📈 Health score increased for account {}", account_id);
    }

    /// 记录requestfailed，降低健康分
    pub fn record_failure(&self, account_id: &str) {
        self.health_scores
            .entry(account_id.to_string())
            .and_modify(|s| *s = (*s - 0.2).max(0.0))
            .or_insert(0.8);
        tracing::warn!("📉 Health score decreased for account {}", account_id);
    }

    /// [NEW] 从accountquotainfo中提取最近的刷新时间戳
    ///
    /// Claude model（sonnet/opus）共用同一个刷新时间，只需取 claude 系列的 reset_time
    /// Return:  Unix 时间戳（s），用于排序时比较
    fn extract_earliest_reset_time(&self, account: &serde_json::Value) -> Option<i64> {
        let models = account
            .get("quota")
            .and_then(|q| q.get("models"))
            .and_then(|m| m.as_array())?;

        let mut earliest_ts: Option<i64> = None;

        for model in models {
            // 优先取 claude 系列的 reset_time（sonnet/opus 共用）
            let model_name = model.get("name").and_then(|n| n.as_str()).unwrap_or("");
            if !model_name.contains("claude") {
                continue;
            }

            if let Some(reset_time_str) = model.get("reset_time").and_then(|r| r.as_str()) {
                if reset_time_str.is_empty() {
                    continue;
                }
                // 解析 ISO 8601 时间字符串为时间戳
                if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(reset_time_str) {
                    let ts = dt.timestamp();
                    if earliest_ts.is_none() || ts < earliest_ts.unwrap() {
                        earliest_ts = Some(ts);
                    }
                }
            }
        }

        // If 没有 claude model的时间，尝试取任意model的最近时间
        if earliest_ts.is_none() {
            for model in models {
                if let Some(reset_time_str) = model.get("reset_time").and_then(|r| r.as_str()) {
                    if reset_time_str.is_empty() {
                        continue;
                    }
                    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(reset_time_str) {
                        let ts = dt.timestamp();
                        if earliest_ts.is_none() || ts < earliest_ts.unwrap() {
                            earliest_ts = Some(ts);
                        }
                    }
                }
            }
        }

        earliest_ts
    }

    /// Get: current所有可用account中收集到的官方下发的所有动态model集合 (Zero Disk I/O)
    pub fn get_all_collected_models(&self) -> std::collections::HashSet<String> {
        let mut all_models = std::collections::HashSet::new();

        // 1. Query in-memory discovered models from DynamicModelRegistry (Zero Disk I/O)
        for model_id in crate::proxy::common::model_registry::DynamicModelRegistry::global().get_available_models(None, true) {
            all_models.insert(model_id);
        }

        // 2. Also keep normalized bucket IDs from in-memory token state
        for entry in self.tokens.iter() {
            let token = entry.value();
            for model_id in token.model_quotas.keys() {
                all_models.insert(model_id.clone());
            }
        }
        all_models
    }

    /// [NEW] 从指定account的动态额度data中get特定model的 max_output_tokens
    ///
    /// # return
    /// - `Some(u64)`: 找到了动态限额data
    /// - `None`: account不存在或该modelNo data（调用方应继续查静态default表）
    pub fn get_model_output_limit_for_account(
        &self,
        account_id: &str,
        model_name: &str,
    ) -> Option<u64> {
        self.tokens
            .get(account_id)
            .and_then(|token| token.model_limits.get(model_name).copied())
    }

    /// Helper to find account ID by email
    pub fn get_account_id_by_email(&self, email: &str) -> Option<String> {
        for entry in self.tokens.iter() {
            if entry.value().email == email {
                return Some(entry.key().clone());
            }
        }
        None
    }

    /// [NEW #3384] getcurrent优先/指定account（如果config了固定account模式）
    pub async fn get_preferred_account_id(&self) -> Option<String> {
        self.preferred_account_id.read().await.clone()
    }

    /// [NEW #3384] get指定account所支持的所有model集合 (Zero Disk I/O)
    pub fn get_account_collected_models(&self, account_id: &str) -> Option<std::collections::HashSet<String>> {
        let entry = self.tokens.get(account_id)?;
        let token = entry.value();
        let mut models = std::collections::HashSet::new();

        // 1. Query in-memory discovered models from DynamicModelRegistry (Zero Disk I/O)
        for model_id in crate::proxy::common::model_registry::DynamicModelRegistry::global().get_available_models(Some(account_id), true) {
            models.insert(model_id);
        }

        // 2. Also keep normalized bucket IDs from in-memory token state
        for model_id in token.model_quotas.keys() {
            models.insert(model_id.clone());
        }

        Some(models)
    }

    /// Set validation blocked status for an account (internal)
    pub async fn set_validation_block(
        &self,
        account_id: &str,
        block_until: i64,
        reason: &str,
    ) -> Result<(), String> {
        if account_id.contains("..") {
            return Err("Invalid account ID: path traversal detected".to_string());
        }

        // 1. Update memory
        if let Some(mut token) = self.tokens.get_mut(account_id) {
            token.validation_blocked = true;
            token.validation_blocked_until = block_until;
        }

        // 2. Persist to disk
        let path = match self.resolve_account_path(account_id) {
            Some(p) => p,
            None => return Err(format!("Invalid account ID format: {}", account_id)),
        };
        let canonical = std::fs::canonicalize(&path)
            .map_err(|e| format!("Account file not found: {:?}", e))?;

        // [NEW] 尝试从消息中提取validate链接 (#1522)
        let extracted_url = if let Ok(parsed_json) =
            serde_json::from_str::<serde_json::Value>(reason)
        {
            // 尝试从特定的 Google RPC error 结构中取
            let mut url = None;
            if let Some(details) = parsed_json.pointer("/error/details") {
                if let Some(arr) = details.as_array() {
                    for detail in arr {
                        if let Some(meta) = detail.get("metadata") {
                            if let Some(v_url) = meta.get("validation_url").and_then(|v| v.as_str())
                            {
                                url = Some(v_url.to_string());
                                break;
                            }
                            if let Some(a_url) = meta.get("appeal_url").and_then(|v| v.as_str()) {
                                url = Some(a_url.to_string());
                                break;
                            }
                        }
                    }
                }
            }
            url
        } else {
            // 回退方案：通过更严格的正则及反序列化解码可能的 \u0026
            let url_regex = regex::Regex::new(r#"https://[^\s"'\\]+"#).unwrap();
            url_regex.find(reason).map(|m| {
                let raw_url = m.as_str().to_string();
                raw_url.replace("\\u0026", "&")
            })
        };

        if let Some(ref url) = extracted_url {
            if let Some(mut token) = self.tokens.get_mut(account_id) {
                token.validation_url = Some(url.clone());
            }
        }

        let reason_owned = reason.to_string();
        update_account_json(&path, move |account| {
            account["validation_blocked"] = serde_json::Value::Bool(true);
            account["validation_blocked_until"] =
                serde_json::Value::Number(serde_json::Number::from(block_until));
            account["validation_blocked_reason"] = serde_json::Value::String(reason_owned);
            if let Some(url) = extracted_url {
                account["validation_url"] = serde_json::Value::String(url);
            }
        })
        .await?;

        // Clear sticky session if blocked
        self.session_accounts.retain(|_, v| *v != account_id);

        tracing::info!(
            "🚫 Account {} validation blocked until {} (reason: {})",
            account_id,
            block_until,
            reason
        );

        Ok(())
    }

    /// Public method to set validation block (called from handlers)
    pub async fn set_validation_block_public(
        &self,
        account_id: &str,
        block_until: i64,
        reason: &str,
    ) -> Result<(), String> {
        self.set_validation_block(account_id, block_until, reason)
            .await
    }

    /// Set is_forbidden status for an account (called when proxy encounters 403)
    pub async fn set_forbidden(&self, account_id: &str, reason: &str) -> Result<(), String> {
        // [FIX] 调用封装好的模块函数，确保线程安全地Update account文件和索引
        crate::modules::account::mark_account_forbidden(account_id, reason)?;

        // Clear sticky session if forbidden
        self.session_accounts.retain(|_, v| *v != account_id);

        // [FIX] 从内存池中移除account，避免retry时再次选中
        self.remove_account(account_id);

        tracing::warn!(
            "🚫 Account {} marked as forbidden (403): {}",
            account_id,
            truncate_reason(reason, 1000)
        );

        Ok(())
    }

    /// [NEW M1] 将account放入内存隔离区（不写盘，冷却时间到期后自动恢复）
    pub async fn quarantine_account(
        &self,
        account_id: &str,
        cooldown_secs: u64,
        reason: &str,
        is_validation: bool,
    ) {
        let now = chrono::Utc::now().timestamp();
        let quarantine_until = now + cooldown_secs as i64;

        self.quarantine_records.insert(
            account_id.to_string(),
            QuarantineRecord {
                quarantined_at: now,
                quarantine_until,
                reason: reason.to_string(),
                is_validation,
            },
        );

        // 清除与此account关联的粘性会话
        self.session_accounts.retain(|_, v| *v != account_id);

        tracing::warn!(
            "🛡️ [Quarantine] Account {} placed in memory quarantine for {}s (until {}), reason: {}",
            account_id,
            cooldown_secs,
            chrono::DateTime::from_timestamp(quarantine_until, 0)
                .map(|dt| dt.format("%H:%M:%S").to_string())
                .unwrap_or_else(|| quarantine_until.to_string()),
            truncate_reason(reason, 200)
        );
    }

    /// [NEW M1] checkaccount是否处于active的内存隔离期
    pub fn is_quarantined(&self, account_id: &str) -> bool {
        if let Some(record) = self.quarantine_records.get(account_id) {
            let now = chrono::Utc::now().timestamp();
            if now < record.quarantine_until {
                return true;
            }
        }
        false
    }

    /// [NEW M1] 清理过期的隔离区记录
    pub fn cleanup_expired_quarantine(&self) {
        let now = chrono::Utc::now().timestamp();
        self.quarantine_records.retain(|account_id, record| {
            if now >= record.quarantine_until {
                tracing::info!(
                    "🛡️ [Quarantine] Account {} quarantine cooldown expired, restored to pool",
                    account_id
                );
                false
            } else {
                true
            }
        });
    }

    /// [NEW M1] getaccount剩余隔离时间（s）
    pub fn get_quarantine_remaining_secs(&self, account_id: &str) -> Option<u64> {
        self.quarantine_records.get(account_id).and_then(|record| {
            let now = chrono::Utc::now().timestamp();
            if record.quarantine_until > now {
                Some((record.quarantine_until - now) as u64)
            } else {
                None
            }
        })
    }
}

/// 截断过长的原因字符串
fn truncate_reason(reason: &str, max_len: usize) -> String {
    if reason.len() <= max_len {
        reason.to_string()
    } else {
        // [FIX] 确保字符截断在有效边界，防止 panic
        let end = reason
            .char_indices()
            .map(|(i, _)| i)
            .filter(|&i| i <= max_len - 3)
            .last()
            .unwrap_or(0);
        format!("{}...", &reason[..end])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn test_classify_forbidden_validation_required() {
        let err1 = r#"{"error":{"code":403,"message":"VALIDATION_REQUIRED: verify your account at https://accounts.google.com/challenge","status":"PERMISSION_DENIED"}}"#;
        let kind1 = classify_forbidden_error(err1);
        assert!(matches!(kind1, ForbiddenKind::ValidationRequired { .. }));
        if let ForbiddenKind::ValidationRequired { validation_url, cooldown_secs } = kind1 {
            assert_eq!(cooldown_secs, 600);
            assert_eq!(validation_url, Some("https://accounts.google.com/challenge".to_string()));
        }

        let err2 = "Please verify your account to continue";
        let kind2 = classify_forbidden_error(err2);
        assert!(matches!(kind2, ForbiddenKind::ValidationRequired { .. }));
    }

    #[test]
    fn test_classify_forbidden_permanent_policy_violation() {
        let err1 = "Account CONSUMER_SUSPENDED: violates terms of service";
        let kind1 = classify_forbidden_error(err1);
        assert!(matches!(kind1, ForbiddenKind::PermanentPolicyViolation { .. }));

        let err2 = "User account has been disabled by administrator";
        let kind2 = classify_forbidden_error(err2);
        assert!(matches!(kind2, ForbiddenKind::PermanentPolicyViolation { .. }));
    }

    #[test]
    fn test_classify_forbidden_transient_quarantine() {
        let err1 = "403 Forbidden: Edge proxy blocked request";
        let kind1 = classify_forbidden_error(err1);
        assert_eq!(kind1, ForbiddenKind::TransientQuarantine { cooldown_secs: 300 });

        let err2 = "Access denied";
        let kind2 = classify_forbidden_error(err2);
        assert_eq!(kind2, ForbiddenKind::TransientQuarantine { cooldown_secs: 300 });
    }

    #[tokio::test]
    async fn test_quarantine_account_lifecycle() {
        let tmp_root = std::env::temp_dir().join(format!(
            "antigravity-quarantine-test-{}",
            uuid::Uuid::new_v4()
        ));
        let manager = TokenManager::new(tmp_root);

        assert!(!manager.is_quarantined("acc_test_1"));
        manager.quarantine_account("acc_test_1", 300, "WAF block", false).await;
        assert!(manager.is_quarantined("acc_test_1"));
        assert!(manager.get_quarantine_remaining_secs("acc_test_1").unwrap() > 0);

        // Simulated immediate expiration
        if let Some(mut rec) = manager.quarantine_records.get_mut("acc_test_1") {
            rec.quarantine_until = chrono::Utc::now().timestamp() - 1;
        }
        assert!(!manager.is_quarantined("acc_test_1"));
        manager.cleanup_expired_quarantine();
        assert!(!manager.quarantine_records.contains_key("acc_test_1"));
    }

    #[test]
    fn test_build_dynamic_model_candidates_agent() {
        let candidates = TokenManager::build_dynamic_model_candidates("gemini-pro-agent").unwrap();
        assert_eq!(candidates[0], "gemini-pro-agent");
        assert!(candidates.contains(&"gemini-3.1-pro-low".to_string()));

        let candidates_high =
            TokenManager::build_dynamic_model_candidates("gemini-3.1-pro-high").unwrap();
        assert_eq!(candidates_high[0], "gemini-3.1-pro-high");
        assert!(candidates_high.contains(&"gemini-pro-agent".to_string()));
    }

    #[tokio::test]
    async fn task_reload_account_preserves_live_limit_and_syncs_disabled_state() {
        let tmp_root = std::env::temp_dir().join(format!(
            "antigravity-token-manager-test-{}",
            uuid::Uuid::new_v4()
        ));
        let accounts_dir = tmp_root.join("accounts");
        std::fs::create_dir_all(&accounts_dir).unwrap();

        let account_id = "acc1";
        let model = "gemini-3-pro-image";
        let email = "a@test.com";
        let now = chrono::Utc::now().timestamp();
        let account_path = accounts_dir.join(format!("{}.json", account_id));

        let account_json = serde_json::json!({
            "id": account_id,
            "email": email,
            "token": {
                "access_token": "atk",
                "refresh_token": "rtk",
                "expires_in": 3600,
                "expiry_timestamp": now + 3600
            },
            "disabled": false,
            "proxy_disabled": false,
            "created_at": now,
            "last_used": now,
            "live_limited_models": {
                model: {
                    "model": model,
                    "status": 429,
                    "reason": "QuotaExhausted",
                    "until": now + 7200,
                    "detected_at": now,
                    "message": "{\"error\":{\"details\":[{\"reason\":\"QUOTA_EXHAUSTED\",\"metadata\":{\"quotaResetDelay\":\"2h\"}}]}}"
                },
                "gemini-3.1-flash-image": {
                    "model": "gemini-3.1-flash-image",
                    "status": 429,
                    "reason": "QuotaExhausted",
                    "until": now + 7200,
                    "detected_at": now,
                    "message": "QUOTA_EXHAUSTED"
                },
                "gemini-2.5-pro": {
                    "model": "gemini-2.5-pro",
                    "status": 429,
                    "reason": "QuotaExhausted",
                    "until": now + 7200,
                    "detected_at": now,
                    "message": "QUOTA_EXHAUSTED; reset after 2h"
                }
            }
        });
        std::fs::write(
            &account_path,
            serde_json::to_string_pretty(&account_json).unwrap(),
        )
        .unwrap();

        let manager = TokenManager::new(tmp_root.clone());
        manager.load_accounts().await.unwrap();
        assert!(manager.tokens.get(account_id).is_some());
        assert!(manager
            .rate_limit_tracker
            .is_rate_limited(account_id, Some(model)));
        assert!(!manager
            .rate_limit_tracker
            .is_rate_limited(account_id, Some("gemini-3.1-flash-image")));
        assert!(!manager
            .rate_limit_tracker
            .is_rate_limited(account_id, Some("gemini-2.5-pro")));

        let temporary_model = "gemini-3.1-flash-image";
        manager.rate_limit_tracker.parse_from_error(
            account_id,
            429,
            Some("60"),
            "temporary rate limit",
            Some(temporary_model.to_string()),
            &[60, 300],
        );
        assert!(manager
            .rate_limit_tracker
            .is_rate_limited(account_id, Some(temporary_model)));
        assert!(manager.clear_rate_limit_memory(account_id));
        assert!(!manager
            .rate_limit_tracker
            .is_rate_limited(account_id, Some(model)));

        manager.reload_account(account_id).await.unwrap();
        assert!(manager
            .rate_limit_tracker
            .is_rate_limited(account_id, Some(model)));
        assert!(!manager
            .rate_limit_tracker
            .is_rate_limited(account_id, Some(temporary_model)));

        // Prime extra caches to ensure remove_account() is really called.
        manager
            .session_accounts
            .insert("sid1".to_string(), account_id.to_string());
        {
            let mut preferred = manager.preferred_account_id.write().await;
            *preferred = Some(account_id.to_string());
        }

        // Mark account as proxy-disabled on disk (manual disable).
        let mut disabled_json = account_json.clone();
        disabled_json["proxy_disabled"] = serde_json::Value::Bool(true);
        disabled_json["proxy_disabled_reason"] = serde_json::Value::String("manual".to_string());
        disabled_json["proxy_disabled_at"] = serde_json::Value::Number(now.into());
        std::fs::write(
            &account_path,
            serde_json::to_string_pretty(&disabled_json).unwrap(),
        )
        .unwrap();

        manager.reload_account(account_id).await.unwrap();

        assert!(manager.tokens.get(account_id).is_none());
        assert!(manager.session_accounts.get("sid1").is_none());
        assert!(manager.preferred_account_id.read().await.is_none());

        disabled_json["proxy_disabled"] = serde_json::Value::Bool(false);
        std::fs::write(
            &account_path,
            serde_json::to_string_pretty(&disabled_json).unwrap(),
        )
        .unwrap();
        manager.reload_account(account_id).await.unwrap();
        assert!(manager
            .rate_limit_tracker
            .is_rate_limited(account_id, Some(model)));

        let restarted = TokenManager::new(tmp_root.clone());
        restarted.load_accounts().await.unwrap();
        assert!(restarted
            .rate_limit_tracker
            .is_rate_limited(account_id, Some(model)));

        let _ = std::fs::remove_dir_all(&tmp_root);
    }

    #[tokio::test]
    async fn task_account_json_update_preserves_live_limits() {
        let tmp_root = std::env::temp_dir().join(format!(
            "antigravity-account-update-test-{}",
            uuid::Uuid::new_v4()
        ));
        let accounts_dir = tmp_root.join("accounts");
        std::fs::create_dir_all(&accounts_dir).unwrap();
        let account_id = "acc-update";
        let account_path = accounts_dir.join(format!("{}.json", account_id));
        let live_limit = serde_json::json!({
            "model": "gemini-3-pro-image",
            "status": 429,
            "reason": "QuotaExhausted",
            "until": chrono::Utc::now().timestamp() + 7200,
            "detected_at": chrono::Utc::now().timestamp(),
            "message": "QUOTA_EXHAUSTED; reset after 2h"
        });
        std::fs::write(
            &account_path,
            serde_json::to_string_pretty(&serde_json::json!({
                "id": account_id,
                "live_limited_models": {
                    "gemini-3-pro-image": live_limit
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let manager = TokenManager::new(tmp_root.clone());
        manager.disable_account(account_id, "test").await.unwrap();

        let updated: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&account_path).unwrap()).unwrap();
        assert_eq!(
            updated["live_limited_models"]["gemini-3-pro-image"],
            live_limit
        );
        assert_eq!(updated["disabled"], true);

        let mut account_snapshot = updated;
        assert!(manager
            .trigger_quota_protection(
                &mut account_snapshot,
                account_id,
                &account_path,
                0,
                10,
                "gemini-3-flash",
            )
            .await
            .unwrap());
        assert!(manager
            .restore_quota_protection(
                &mut account_snapshot,
                account_id,
                &account_path,
                "gemini-3-flash",
            )
            .await
            .unwrap());

        account_snapshot["proxy_disabled"] = serde_json::Value::Bool(true);
        account_snapshot["proxy_disabled_reason"] =
            serde_json::Value::String("quota_protection".to_string());
        let quota = serde_json::json!({
            "models": [{ "name": "gemini-3-flash", "percentage": 0 }]
        });
        let config = crate::models::QuotaProtectionConfig {
            enabled: true,
            threshold_percentage: 10,
            monitored_models: vec!["gemini-3-flash".to_string()],
        };
        manager
            .check_and_restore_quota(&mut account_snapshot, &account_path, &quota, &config)
            .await;

        update_account_json(&account_path, |latest| {
            latest["validation_blocked"] = serde_json::Value::Bool(true);
            latest["validation_blocked_until"] =
                serde_json::Value::Number((chrono::Utc::now().timestamp() - 1).into());
            latest["validation_blocked_reason"] = serde_json::Value::String("expired".to_string());
        })
        .await
        .unwrap();
        manager.load_single_account(&account_path).await.unwrap();

        let updated: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&account_path).unwrap()).unwrap();
        assert_eq!(
            updated["live_limited_models"]["gemini-3-pro-image"],
            live_limit
        );
        assert_eq!(updated["validation_blocked"], true);
        assert_eq!(
            updated["protected_models"],
            serde_json::json!(["gemini-3-flash"])
        );

        let _ = std::fs::remove_dir_all(&tmp_root);
    }

    #[tokio::test]
    async fn task_image_selection_respects_queue_deadline() {
        let result = wait_for_image_token_selection(
            tokio::time::Instant::now() + std::time::Duration::from_millis(20),
            std::future::pending::<()>(),
        )
        .await;
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn task_image_queue_reselects_without_scheduler_notification() {
        let (_sender, mut changes) = tokio::sync::watch::channel(0);
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            wait_for_image_account_change(&mut changes, std::time::Duration::from_secs(1)),
        )
        .await;
        assert_eq!(result, Ok(true));
    }

    #[tokio::test]
    async fn task_short_limit_buffer_reselects_without_blocking_runtime() {
        let tmp_root = std::env::temp_dir().join(format!(
            "antigravity-short-limit-test-{}",
            uuid::Uuid::new_v4()
        ));
        let accounts_dir = tmp_root.join("accounts");
        std::fs::create_dir_all(&accounts_dir).unwrap();
        let account_id = "acc-short-limit";
        let model = "gemini-3-flash";
        let now = chrono::Utc::now().timestamp();
        std::fs::write(
            accounts_dir.join(format!("{}.json", account_id)),
            serde_json::to_string_pretty(&serde_json::json!({
                "id": account_id,
                "email": "short-limit@test.com",
                "token": {
                    "access_token": "atk",
                    "refresh_token": "rtk",
                    "expires_in": 3600,
                    "expiry_timestamp": now + 3600,
                    "project_id": "pid"
                },
                "quota": {
                    "models": [{ "name": model, "percentage": 100 }]
                },
                "disabled": false,
                "proxy_disabled": false,
                "created_at": now,
                "last_used": now
            }))
            .unwrap(),
        )
        .unwrap();

        let manager = TokenManager::new(tmp_root.clone());
        manager.load_accounts().await.unwrap();
        manager.rate_limit_tracker.parse_from_error(
            account_id,
            429,
            Some("1"),
            r#"{"error":{"details":[{"reason":"QUOTA_EXHAUSTED"}]}}"#,
            Some(model.to_string()),
            &[60, 300],
        );

        let selected = tokio::time::timeout(
            std::time::Duration::from_secs(4),
            manager.get_token("gemini", false, None, model),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(selected.3, account_id);
        assert!(!manager.is_rate_limited(account_id, Some(model)).await);

        let _ = std::fs::remove_dir_all(&tmp_root);
    }

    #[tokio::test]
    async fn task_concurrent_image_limits_persist_and_clear_exact_bucket() {
        let tmp_root = std::env::temp_dir().join(format!(
            "antigravity-live-limit-test-{}",
            uuid::Uuid::new_v4()
        ));
        let accounts_dir = tmp_root.join("accounts");
        std::fs::create_dir_all(&accounts_dir).unwrap();
        let account_id = "acc-concurrent";
        let account_path = accounts_dir.join(format!("{}.json", account_id));
        std::fs::write(
            &account_path,
            serde_json::to_string_pretty(&serde_json::json!({
                "id": account_id,
                "email": "concurrent@test.com",
                "live_limited_models": {}
            }))
            .unwrap(),
        )
        .unwrap();

        let manager = TokenManager::new(tmp_root.clone());
        let body = r#"{"error":{"details":[{"reason":"QUOTA_EXHAUSTED","metadata":{"quotaResetDelay":"72h"}}]}}"#;
        assert!(!manager
            .mark_rate_limited_fast(
                account_id,
                429,
                None,
                body,
                Some("gemini-3.1-flash-image"),
            )
            .await);
        assert!(manager
            .rate_limit_tracker
            .is_rate_limited(account_id, Some("gemini-3.1-flash-image")));
        let persisted: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&account_path).unwrap()).unwrap();
        let flash_limit = &persisted["live_limited_models"]["gemini-3.1-flash-image"];
        assert_eq!(flash_limit["status"], 429);
        assert!(
            flash_limit["until"].as_i64().unwrap() - chrono::Utc::now().timestamp() > 71 * 3600
        );

        manager.clear_persisted_live_limit(account_id, Some("gemini-3.1-flash-image-4k"));
        std::thread::scope(|scope| {
            for model in ["gemini-3.1-flash-image", "gemini-3-pro-image"] {
                let manager = &manager;
                scope.spawn(move || {
                    manager.record_rate_limit_atomic(
                        account_id,
                        429,
                        None,
                        body,
                        Some(model),
                        &[60, 300],
                        TrackerParserMode::Current,
                    );
                });
            }
        });

        let persisted: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&account_path).unwrap()).unwrap();
        let limits = persisted["live_limited_models"].as_object().unwrap();
        assert!(limits.contains_key("gemini-3.1-flash-image"));
        assert!(limits.contains_key("gemini-3-pro-image"));

        manager.clear_persisted_live_limit(account_id, Some("gemini-3.1-flash-image-4k"));
        let persisted: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&account_path).unwrap()).unwrap();
        let limits = persisted["live_limited_models"].as_object().unwrap();
        assert!(!limits.contains_key("gemini-3.1-flash-image"));
        assert!(limits.contains_key("gemini-3-pro-image"));

        std::thread::scope(|scope| {
            scope.spawn(|| {
                manager.record_rate_limit_atomic(
                    account_id,
                    429,
                    None,
                    body,
                    Some("gemini-3-pro-image"),
                    &[60, 300],
                    TrackerParserMode::Current,
                );
            });
            scope.spawn(|| {
                manager.clear_persisted_live_limit(account_id, Some("gemini-3-pro-image"));
            });
        });
        let persisted: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&account_path).unwrap()).unwrap();
        let disk_has_limit = persisted["live_limited_models"]
            .as_object()
            .unwrap()
            .contains_key("gemini-3-pro-image");
        assert_eq!(
            disk_has_limit,
            manager
                .rate_limit_tracker
                .is_rate_limited(account_id, Some("gemini-3-pro-image"))
        );

        let _ = std::fs::remove_dir_all(&tmp_root);
    }

    #[tokio::test]
    async fn test_fixed_account_mode_skips_preferred_when_disabled_on_disk_without_reload() {
        let tmp_root = std::env::temp_dir().join(format!(
            "antigravity-token-manager-test-fixed-mode-{}",
            uuid::Uuid::new_v4()
        ));
        let accounts_dir = tmp_root.join("accounts");
        std::fs::create_dir_all(&accounts_dir).unwrap();

        let now = chrono::Utc::now().timestamp();

        let write_account = |id: &str, email: &str, proxy_disabled: bool| {
            let account_path = accounts_dir.join(format!("{}.json", id));
            let json = serde_json::json!({
                "id": id,
                "email": email,
                "token": {
                    "access_token": format!("atk-{}", id),
                    "refresh_token": format!("rtk-{}", id),
                    "expires_in": 3600,
                    "expiry_timestamp": now + 3600,
                    "project_id": format!("pid-{}", id)
                },
                "quota": {
                    "models": [
                        { "name": "gemini-1.5-flash", "percentage": 100 }
                    ]
                },
                "disabled": false,
                "proxy_disabled": proxy_disabled,
                "proxy_disabled_reason": if proxy_disabled { "manual" } else { "" },
                "quota": {
                    "models": [
                        { "name": "gemini-3-flash", "percentage": 100 }
                    ]
                },
                "created_at": now,
                "last_used": now
            });
            std::fs::write(&account_path, serde_json::to_string_pretty(&json).unwrap()).unwrap();
        };

        // Two accounts in pool.
        write_account("acc1", "a@test.com", false);
        write_account("acc2", "b@test.com", false);

        let manager = TokenManager::new(tmp_root.clone());
        manager.load_accounts().await.unwrap();

        // Enable fixed account mode for acc1.
        manager
            .set_preferred_account(Some("acc1".to_string()))
            .await;

        // Disable acc1 on disk WITHOUT reloading the in-memory pool (simulates stale cache).
        write_account("acc1", "a@test.com", true);

        let (_token, _project_id, email, account_id, _wait_ms) = manager
            .get_token("gemini", false, Some("sid1"), "gemini-1.5-flash")
            .await
            .unwrap();

        // Should fall back to another account instead of using the disabled preferred one.
        assert_eq!(account_id, "acc2");
        assert_eq!(email, "b@test.com");
        assert!(manager.tokens.get("acc1").is_none());
        assert!(manager.get_preferred_account().await.is_none());

        let _ = std::fs::remove_dir_all(&tmp_root);
    }

    #[tokio::test]
    async fn test_collected_models_preserve_raw_quota_model_names_for_model_listing() {
        let tmp_root = std::env::temp_dir().join(format!(
            "antigravity-token-manager-test-raw-models-{}",
            uuid::Uuid::new_v4()
        ));
        let accounts_dir = tmp_root.join("accounts");
        std::fs::create_dir_all(&accounts_dir).unwrap();

        let now = chrono::Utc::now().timestamp();
        let account_path = accounts_dir.join("acc1.json");
        let account_json = serde_json::json!({
            "id": "acc1",
            "email": "a@test.com",
            "token": {
                "access_token": "atk",
                "refresh_token": "rtk",
                "expires_in": 3600,
                "expiry_timestamp": now + 3600
            },
            "quota": {
                "models": [
                    { "name": "gemini-3-flash-agent", "percentage": 88 }
                ]
            },
            "disabled": false,
            "proxy_disabled": false,
            "created_at": now,
            "last_used": now
        });
        std::fs::write(
            &account_path,
            serde_json::to_string_pretty(&account_json).unwrap(),
        )
        .unwrap();

        let manager = TokenManager::new(tmp_root.clone());
        manager.load_accounts().await.unwrap();

        let collected_models = manager.get_all_collected_models();
        assert!(collected_models.contains("gemini-3-flash-agent"));
        // Keep the normalized quota bucket too; it is used for quota/protection checks.
        assert!(collected_models.contains("gemini-3-flash"));

        let _ = std::fs::remove_dir_all(&tmp_root);
    }

    #[tokio::test]
    async fn test_sticky_session_skips_bound_account_when_disabled_on_disk_without_reload() {
        let tmp_root = std::env::temp_dir().join(format!(
            "antigravity-token-manager-test-sticky-disabled-{}",
            uuid::Uuid::new_v4()
        ));
        let accounts_dir = tmp_root.join("accounts");
        std::fs::create_dir_all(&accounts_dir).unwrap();

        let now = chrono::Utc::now().timestamp();

        let write_account = |id: &str, email: &str, percentage: i64, proxy_disabled: bool| {
            let account_path = accounts_dir.join(format!("{}.json", id));
            let json = serde_json::json!({
                "id": id,
                "email": email,
                "token": {
                    "access_token": format!("atk-{}", id),
                    "refresh_token": format!("rtk-{}", id),
                    "expires_in": 3600,
                    "expiry_timestamp": now + 3600,
                    "project_id": format!("pid-{}", id)
                },
                "quota": {
                    "models": [
                        { "name": "gemini-1.5-flash", "percentage": percentage }
                    ]
                },
                "disabled": false,
                "proxy_disabled": proxy_disabled,
                "proxy_disabled_reason": if proxy_disabled { "manual" } else { "" },
                "created_at": now,
                "last_used": now
            });
            std::fs::write(&account_path, serde_json::to_string_pretty(&json).unwrap()).unwrap();
        };

        // Two accounts in pool. acc1 has higher quota -> should be selected and bound first.
        write_account("acc1", "a@test.com", 90, false);
        write_account("acc2", "b@test.com", 10, false);

        let manager = TokenManager::new(tmp_root.clone());
        manager.load_accounts().await.unwrap();

        // Prime: first request should bind the session to acc1.
        let (_token, _project_id, _email, account_id, _wait_ms) = manager
            .get_token("gemini", false, Some("sid1"), "gemini-1.5-flash")
            .await
            .unwrap();
        assert_eq!(account_id, "acc1");
        assert_eq!(
            manager.session_accounts.get("sid1").map(|v| v.clone()),
            Some("acc1".to_string())
        );

        // Disable acc1 on disk WITHOUT reloading the in-memory pool (simulates stale cache).
        write_account("acc1", "a@test.com", 90, true);

        let (_token, _project_id, email, account_id, _wait_ms) = manager
            .get_token("gemini", false, Some("sid1"), "gemini-1.5-flash")
            .await
            .unwrap();

        // Should fall back to another account instead of reusing the disabled bound one.
        assert_eq!(account_id, "acc2");
        assert_eq!(email, "b@test.com");
        assert!(manager.tokens.get("acc1").is_none());
        assert_ne!(
            manager.session_accounts.get("sid1").map(|v| v.clone()),
            Some("acc1".to_string())
        );

        let _ = std::fs::remove_dir_all(&tmp_root);
    }

    /// 创建测试用的 ProxyToken
    fn create_test_token(
        email: &str,
        tier: Option<&str>,
        health_score: f32,
        reset_time: Option<i64>,
        remaining_quota: Option<i32>,
    ) -> ProxyToken {
        ProxyToken {
            account_id: email.to_string(),
            access_token: "test_token".to_string(),
            refresh_token: "test_refresh".to_string(),
            expires_in: 3600,
            timestamp: chrono::Utc::now().timestamp() + 3600,
            email: email.to_string(),
            account_path: PathBuf::from("/tmp/test"),
            project_id: None,
            subscription_tier: tier.map(|s| s.to_string()),
            remaining_quota,
            min_quota_pct: remaining_quota,
            weekly_exhausted: false,
            is_forbidden: false,
            protected_models: HashSet::new(),
            health_score,
            reset_time,
            validation_blocked: false,
            validation_blocked_until: 0,
            validation_url: None,
            model_quotas: HashMap::new(),
            model_limits: HashMap::new(),
            device_profile: None,
        }
    }

    /// 测试排序比较函数（与 get_token_internal 中的逻辑一致）
    fn compare_tokens(a: &ProxyToken, b: &ProxyToken) -> Ordering {
        const RESET_TIME_THRESHOLD_SECS: i64 = 600; // 10 min阈值

        let tier_priority = |tier: &Option<String>| {
            let t = tier.as_deref().unwrap_or("").to_lowercase();
            if t.contains("ultra") {
                0
            } else if t.contains("pro") {
                1
            } else if t.contains("free") {
                2
            } else {
                3
            }
        };

        // First: compare by subscription tier
        let tier_cmp =
            tier_priority(&a.subscription_tier).cmp(&tier_priority(&b.subscription_tier));
        if tier_cmp != Ordering::Equal {
            return tier_cmp;
        }

        // Second: compare by health score (higher is better)
        let health_cmp = b
            .health_score
            .partial_cmp(&a.health_score)
            .unwrap_or(Ordering::Equal);
        if health_cmp != Ordering::Equal {
            return health_cmp;
        }

        // Third: compare by reset time (earlier/closer is better)
        let reset_a = a.reset_time.unwrap_or(i64::MAX);
        let reset_b = b.reset_time.unwrap_or(i64::MAX);
        let reset_diff = (reset_a - reset_b).abs();

        if reset_diff >= RESET_TIME_THRESHOLD_SECS {
            let reset_cmp = reset_a.cmp(&reset_b);
            if reset_cmp != Ordering::Equal {
                return reset_cmp;
            }
        }

        // Fourth: compare by remaining quota percentage (higher is better)
        let quota_a = a.remaining_quota.unwrap_or(0);
        let quota_b = b.remaining_quota.unwrap_or(0);
        quota_b.cmp(&quota_a)
    }

    #[test]
    fn test_sorting_tier_priority() {
        // ULTRA > PRO > FREE
        let ultra = create_test_token("ultra@test.com", Some("ULTRA"), 1.0, None, Some(50));
        let pro = create_test_token("pro@test.com", Some("PRO"), 1.0, None, Some(50));
        let free = create_test_token("free@test.com", Some("FREE"), 1.0, None, Some(50));

        assert_eq!(compare_tokens(&ultra, &pro), Ordering::Less);
        assert_eq!(compare_tokens(&pro, &free), Ordering::Less);
        assert_eq!(compare_tokens(&ultra, &free), Ordering::Less);
        assert_eq!(compare_tokens(&free, &ultra), Ordering::Greater);
    }

    #[test]
    fn test_sorting_health_score_priority() {
        // 同等级下，健康分高的优先
        let high_health = create_test_token("high@test.com", Some("PRO"), 1.0, None, Some(50));
        let low_health = create_test_token("low@test.com", Some("PRO"), 0.5, None, Some(50));

        assert_eq!(compare_tokens(&high_health, &low_health), Ordering::Less);
        assert_eq!(compare_tokens(&low_health, &high_health), Ordering::Greater);
    }

    #[test]
    fn test_sorting_reset_time_priority() {
        let now = chrono::Utc::now().timestamp();

        // 刷新时间更近（30min后）的优先于更远（5h后）的
        let soon_reset = create_test_token(
            "soon@test.com",
            Some("PRO"),
            1.0,
            Some(now + 1800),
            Some(50),
        ); // 30min后
        let late_reset = create_test_token(
            "late@test.com",
            Some("PRO"),
            1.0,
            Some(now + 18000),
            Some(50),
        ); // 5h后

        assert_eq!(compare_tokens(&soon_reset, &late_reset), Ordering::Less);
        assert_eq!(compare_tokens(&late_reset, &soon_reset), Ordering::Greater);
    }

    #[test]
    fn test_sorting_reset_time_threshold() {
        let now = chrono::Utc::now().timestamp();

        // 差异小于10min（600s）视为相同优先级，此时按quota排序
        let reset_a = create_test_token("a@test.com", Some("PRO"), 1.0, Some(now + 1800), Some(80)); // 30min后, 80%quota
        let reset_b = create_test_token("b@test.com", Some("PRO"), 1.0, Some(now + 2100), Some(50)); // 35min后, 50%quota

        // 差5min < 10min阈值，视为相同，按quota排序（80% > 50%）
        assert_eq!(compare_tokens(&reset_a, &reset_b), Ordering::Less);
    }

    #[test]
    fn test_sorting_reset_time_beyond_threshold() {
        let now = chrono::Utc::now().timestamp();

        // 差异超过10min，按刷新时间排序（忽略quota）
        let soon_low_quota = create_test_token(
            "soon@test.com",
            Some("PRO"),
            1.0,
            Some(now + 1800),
            Some(20),
        ); // 30min后, 20%
        let late_high_quota = create_test_token(
            "late@test.com",
            Some("PRO"),
            1.0,
            Some(now + 18000),
            Some(90),
        ); // 5h后, 90%

        // 差4.5h > 10min，刷新时间优先，30min < 5h
        assert_eq!(
            compare_tokens(&soon_low_quota, &late_high_quota),
            Ordering::Less
        );
    }

    #[test]
    fn test_sorting_quota_fallback() {
        // 其他条件相同时，quota高的优先
        let high_quota = create_test_token("high@test.com", Some("PRO"), 1.0, None, Some(80));
        let low_quota = create_test_token("low@test.com", Some("PRO"), 1.0, None, Some(20));

        assert_eq!(compare_tokens(&high_quota, &low_quota), Ordering::Less);
        assert_eq!(compare_tokens(&low_quota, &high_quota), Ordering::Greater);
    }

    #[test]
    fn test_sorting_missing_reset_time() {
        let now = chrono::Utc::now().timestamp();

        // 没有 reset_time 的account应该排在有 reset_time 的后面
        let with_reset = create_test_token(
            "with@test.com",
            Some("PRO"),
            1.0,
            Some(now + 1800),
            Some(50),
        );
        let without_reset = create_test_token("without@test.com", Some("PRO"), 1.0, None, Some(50));

        assert_eq!(compare_tokens(&with_reset, &without_reset), Ordering::Less);
    }

    #[test]
    fn test_full_sorting_integration() {
        let now = chrono::Utc::now().timestamp();

        let mut tokens = vec![
            create_test_token(
                "free_high@test.com",
                Some("FREE"),
                1.0,
                Some(now + 1800),
                Some(90),
            ),
            create_test_token(
                "pro_low_health@test.com",
                Some("PRO"),
                0.5,
                Some(now + 1800),
                Some(90),
            ),
            create_test_token(
                "pro_soon@test.com",
                Some("PRO"),
                1.0,
                Some(now + 1800),
                Some(50),
            ), // 30min后
            create_test_token(
                "pro_late@test.com",
                Some("PRO"),
                1.0,
                Some(now + 18000),
                Some(90),
            ), // 5h后
            create_test_token(
                "ultra@test.com",
                Some("ULTRA"),
                1.0,
                Some(now + 36000),
                Some(10),
            ),
        ];

        tokens.sort_by(compare_tokens);

        // 预期顺序:
        // 1. ULTRA (最高等级，即使刷新时间最远)
        // 2. PRO + 高健康分 + 30min后刷新
        // 3. PRO + 高健康分 + 5h后刷新
        // 4. PRO + 低健康分
        // 5. FREE (最低等级，即使quota最高)
        assert_eq!(tokens[0].email, "ultra@test.com");
        assert_eq!(tokens[1].email, "pro_soon@test.com");
        assert_eq!(tokens[2].email, "pro_late@test.com");
        assert_eq!(tokens[3].email, "pro_low_health@test.com");
        assert_eq!(tokens[4].email, "free_high@test.com");
    }

    #[test]
    fn test_realistic_scenario() {
        // 模拟user描述的场景:
        // a account claude 4h55m 后刷新
        // b account claude 31m 后刷新
        // 应该优先使用 b（31min后刷新）
        let now = chrono::Utc::now().timestamp();

        let account_a = create_test_token(
            "a@test.com",
            Some("PRO"),
            1.0,
            Some(now + 295 * 60),
            Some(80),
        ); // 4h55m
        let account_b = create_test_token(
            "b@test.com",
            Some("PRO"),
            1.0,
            Some(now + 31 * 60),
            Some(30),
        ); // 31m

        // b 应该排在 a 前面（刷新时间更近）
        assert_eq!(compare_tokens(&account_b, &account_a), Ordering::Less);

        let mut tokens = vec![account_a.clone(), account_b.clone()];
        tokens.sort_by(compare_tokens);

        assert_eq!(tokens[0].email, "b@test.com");
        assert_eq!(tokens[1].email, "a@test.com");
    }

    #[test]
    fn test_extract_earliest_reset_time() {
        let manager = TokenManager::new(PathBuf::from("/tmp/test"));

        // 测试包含 claude model的 reset_time 提取
        let account_with_claude = serde_json::json!({
            "quota": {
                "models": [
                    {"name": "gemini-flash", "reset_time": "2025-01-31T10:00:00Z"},
                    {"name": "claude-sonnet", "reset_time": "2025-01-31T08:00:00Z"},
                    {"name": "claude-opus", "reset_time": "2025-01-31T08:00:00Z"}
                ]
            }
        });

        let result = manager.extract_earliest_reset_time(&account_with_claude);
        assert!(result.is_some());
        // 应该return claude 的时间（08:00）而不是 gemini 的（10:00）
        let expected_ts = chrono::DateTime::parse_from_rfc3339("2025-01-31T08:00:00Z")
            .unwrap()
            .timestamp();
        assert_eq!(result.unwrap(), expected_ts);
    }

    #[test]
    fn test_extract_reset_time_no_claude() {
        let manager = TokenManager::new(PathBuf::from("/tmp/test"));

        // 没有 claude model时，应该取任意model的最近时间
        let account_no_claude = serde_json::json!({
            "quota": {
                "models": [
                    {"name": "gemini-flash", "reset_time": "2025-01-31T10:00:00Z"},
                    {"name": "gemini-pro", "reset_time": "2025-01-31T08:00:00Z"}
                ]
            }
        });

        let result = manager.extract_earliest_reset_time(&account_no_claude);
        assert!(result.is_some());
        let expected_ts = chrono::DateTime::parse_from_rfc3339("2025-01-31T08:00:00Z")
            .unwrap()
            .timestamp();
        assert_eq!(result.unwrap(), expected_ts);
    }

    #[test]
    fn test_extract_reset_time_missing_quota() {
        let manager = TokenManager::new(PathBuf::from("/tmp/test"));

        // 没有 quota 字段时应return None
        let account_no_quota = serde_json::json!({
            "email": "test@test.com"
        });

        assert!(manager
            .extract_earliest_reset_time(&account_no_quota)
            .is_none());
    }

    // ===== P2C 算法测试 =====

    /// 创建带 protected_models 的测试 Token
    fn create_test_token_with_protected(
        email: &str,
        remaining_quota: Option<i32>,
        protected_models: HashSet<String>,
    ) -> ProxyToken {
        ProxyToken {
            account_id: email.to_string(),
            access_token: "test_token".to_string(),
            refresh_token: "test_refresh".to_string(),
            expires_in: 3600,
            timestamp: chrono::Utc::now().timestamp() + 3600,
            email: email.to_string(),
            account_path: PathBuf::from("/tmp/test"),
            project_id: None,
            subscription_tier: Some("PRO".to_string()),
            remaining_quota,
            min_quota_pct: remaining_quota,
            weekly_exhausted: false,
            is_forbidden: false,
            protected_models,
            health_score: 1.0,
            reset_time: None,
            validation_blocked: false,
            validation_blocked_until: 0,
            validation_url: None,
            model_quotas: HashMap::new(),
            model_limits: HashMap::new(),
            device_profile: None,
        }
    }

    #[test]
    fn test_p2c_selects_higher_quota() {
        // P2C 应选择quota更高的account
        let manager = TokenManager::new(PathBuf::from("/tmp/test"));

        let low_quota = create_test_token("low@test.com", Some("PRO"), 1.0, None, Some(20));
        let high_quota = create_test_token("high@test.com", Some("PRO"), 1.0, None, Some(80));

        let candidates = vec![low_quota, high_quota];
        let attempted: HashSet<String> = HashSet::new();

        // 运行多次确保选择高quotaaccount
        for _ in 0..10 {
            let result = manager.select_with_p2c(&candidates, &attempted, "claude-sonnet", false);
            assert!(result.is_some());
            // P2C 从两个候选中选择quota更高的
            // 由于只有两个候选，应该总是选择 high_quota
            assert_eq!(result.unwrap().email, "high@test.com");
        }
    }

    #[test]
    fn test_p2c_skips_attempted() {
        // P2C 应跳过已尝试的account
        let manager = TokenManager::new(PathBuf::from("/tmp/test"));

        let token_a = create_test_token("a@test.com", Some("PRO"), 1.0, None, Some(80));
        let token_b = create_test_token("b@test.com", Some("PRO"), 1.0, None, Some(50));

        let candidates = vec![token_a, token_b];
        let mut attempted: HashSet<String> = HashSet::new();
        attempted.insert("a@test.com".to_string());

        let result = manager.select_with_p2c(&candidates, &attempted, "claude-sonnet", false);
        assert!(result.is_some());
        assert_eq!(result.unwrap().email, "b@test.com");
    }

    #[test]
    fn test_p2c_skips_protected_models() {
        // P2C 应跳过对目标model有保护的account (quota_protection_enabled = true)
        let manager = TokenManager::new(PathBuf::from("/tmp/test"));

        let mut protected = HashSet::new();
        protected.insert("claude-sonnet".to_string());

        let protected_account =
            create_test_token_with_protected("protected@test.com", Some(90), protected);
        let normal_account =
            create_test_token_with_protected("normal@test.com", Some(50), HashSet::new());

        let candidates = vec![protected_account, normal_account];
        let attempted: HashSet<String> = HashSet::new();

        let result = manager.select_with_p2c(&candidates, &attempted, "claude-sonnet", true);
        assert!(result.is_some());
        assert_eq!(result.unwrap().email, "normal@test.com");
    }

    #[test]
    fn test_p2c_single_candidate() {
        // 单候选时直接return
        let manager = TokenManager::new(PathBuf::from("/tmp/test"));

        let token = create_test_token("single@test.com", Some("PRO"), 1.0, None, Some(50));
        let candidates = vec![token];
        let attempted: HashSet<String> = HashSet::new();

        let result = manager.select_with_p2c(&candidates, &attempted, "claude-sonnet", false);
        assert!(result.is_some());
        assert_eq!(result.unwrap().email, "single@test.com");
    }

    #[test]
    fn test_p2c_empty_candidates() {
        // empty候选return None
        let manager = TokenManager::new(PathBuf::from("/tmp/test"));

        let candidates: Vec<ProxyToken> = vec![];
        let attempted: HashSet<String> = HashSet::new();

        let result = manager.select_with_p2c(&candidates, &attempted, "claude-sonnet", false);
        assert!(result.is_none());
    }

    #[test]
    fn test_p2c_all_attempted() {
        // 所有account都已尝试时return None
        let manager = TokenManager::new(PathBuf::from("/tmp/test"));

        let token_a = create_test_token("a@test.com", Some("PRO"), 1.0, None, Some(80));
        let token_b = create_test_token("b@test.com", Some("PRO"), 1.0, None, Some(50));

        let candidates = vec![token_a, token_b];
        let mut attempted: HashSet<String> = HashSet::new();
        attempted.insert("a@test.com".to_string());
        attempted.insert("b@test.com".to_string());

        let result = manager.select_with_p2c(&candidates, &attempted, "claude-sonnet", false);
        assert!(result.is_none());
    }

    // ===== Ultra 优先逻辑测试 =====

    /// 测试 is_ultra_required_model Helper functions
    #[test]
    fn test_is_ultra_required_model() {
        // 需要 Ultra account的高端model
        const ULTRA_REQUIRED_MODELS: &[&str] = &["claude-opus-4-6", "claude-opus-4-5", "opus"];

        fn is_ultra_required_model(model: &str) -> bool {
            let lower = model.to_lowercase();
            ULTRA_REQUIRED_MODELS.iter().any(|m| lower.contains(m))
        }

        // 应该识别为高端model
        assert!(is_ultra_required_model("claude-opus-4-6"));
        assert!(is_ultra_required_model("claude-opus-4-5"));
        assert!(is_ultra_required_model("Claude-Opus-4-6")); // 大小写不敏感
        assert!(is_ultra_required_model("CLAUDE-OPUS-4-5")); // 大小写不敏感
        assert!(is_ultra_required_model("opus")); // 通配匹配
        assert!(is_ultra_required_model("opus-4-6-latest"));
        assert!(is_ultra_required_model("models/claude-opus-4-6"));

        // 应该识别为普通model
        assert!(!is_ultra_required_model("claude-sonnet-4-5"));
        assert!(!is_ultra_required_model("claude-sonnet"));
        assert!(!is_ultra_required_model("gemini-1.5-flash"));
        assert!(!is_ultra_required_model("gemini-2.0-pro"));
        assert!(!is_ultra_required_model("claude-haiku"));
    }

    /// 测试高端model排序：Ultra account优先于 Pro account（即使 Pro quota更高）
    #[test]
    fn test_ultra_priority_for_high_end_models() {
        const RESET_TIME_THRESHOLD_SECS: i64 = 600;

        // 模拟高端modelSort logic
        fn compare_tokens_for_model(
            a: &ProxyToken,
            b: &ProxyToken,
            target_model: &str,
        ) -> Ordering {
            const ULTRA_REQUIRED_MODELS: &[&str] = &["claude-opus-4-6", "claude-opus-4-5", "opus"];
            let requires_ultra = {
                let lower = target_model.to_lowercase();
                ULTRA_REQUIRED_MODELS.iter().any(|m| lower.contains(m))
            };

            let tier_priority = |tier: &Option<String>| {
                let t = tier.as_deref().unwrap_or("").to_lowercase();
                if t.contains("ultra") {
                    0
                } else if t.contains("pro") {
                    1
                } else if t.contains("free") {
                    2
                } else {
                    3
                }
            };

            // Priority 0: 高端model时，订阅等级优先
            if requires_ultra {
                let tier_cmp =
                    tier_priority(&a.subscription_tier).cmp(&tier_priority(&b.subscription_tier));
                if tier_cmp != Ordering::Equal {
                    return tier_cmp;
                }
            }

            // Priority 1: Quota (higher is better)
            let quota_a = a.remaining_quota.unwrap_or(0);
            let quota_b = b.remaining_quota.unwrap_or(0);
            let quota_cmp = quota_b.cmp(&quota_a);
            if quota_cmp != Ordering::Equal {
                return quota_cmp;
            }

            // Priority 2: Health score
            let health_cmp = b
                .health_score
                .partial_cmp(&a.health_score)
                .unwrap_or(Ordering::Equal);
            if health_cmp != Ordering::Equal {
                return health_cmp;
            }

            // Priority 3: Tier (for non-high-end models)
            if !requires_ultra {
                let tier_cmp =
                    tier_priority(&a.subscription_tier).cmp(&tier_priority(&b.subscription_tier));
                if tier_cmp != Ordering::Equal {
                    return tier_cmp;
                }
            }

            Ordering::Equal
        }

        // 创建测试account：Ultra 低quota vs Pro 高quota
        let ultra_low_quota =
            create_test_token("ultra@test.com", Some("ULTRA"), 1.0, None, Some(20));
        let pro_high_quota = create_test_token("pro@test.com", Some("PRO"), 1.0, None, Some(80));

        // 高端model (Opus 4.6): Ultra 应该优先，即使quota低
        assert_eq!(
            compare_tokens_for_model(&ultra_low_quota, &pro_high_quota, "claude-opus-4-6"),
            Ordering::Less, // Ultra 排在前面
            "Opus 4.6 should prefer Ultra account over Pro even with lower quota"
        );

        // 高端model (Opus 4.5): Ultra 应该优先
        assert_eq!(
            compare_tokens_for_model(&ultra_low_quota, &pro_high_quota, "claude-opus-4-5"),
            Ordering::Less,
            "Opus 4.5 should prefer Ultra account over Pro"
        );

        // 普通model (Sonnet): 高quota Pro 应该优先
        assert_eq!(
            compare_tokens_for_model(&ultra_low_quota, &pro_high_quota, "claude-sonnet-4-5"),
            Ordering::Greater, // Pro (高quota) 排在前面
            "Sonnet should prefer high-quota Pro over low-quota Ultra"
        );

        // 普通model (Flash): 高quota Pro 应该优先
        assert_eq!(
            compare_tokens_for_model(&ultra_low_quota, &pro_high_quota, "gemini-1.5-flash"),
            Ordering::Greater,
            "Flash should prefer high-quota Pro over low-quota Ultra"
        );
    }

    /// 测试排序：同为 Ultra 时按quota排序
    #[test]
    fn test_ultra_accounts_sorted_by_quota() {
        fn compare_tokens_for_model(
            a: &ProxyToken,
            b: &ProxyToken,
            target_model: &str,
        ) -> Ordering {
            const ULTRA_REQUIRED_MODELS: &[&str] = &["claude-opus-4-6", "claude-opus-4-5", "opus"];
            let requires_ultra = {
                let lower = target_model.to_lowercase();
                ULTRA_REQUIRED_MODELS.iter().any(|m| lower.contains(m))
            };

            let tier_priority = |tier: &Option<String>| {
                let t = tier.as_deref().unwrap_or("").to_lowercase();
                if t.contains("ultra") {
                    0
                } else if t.contains("pro") {
                    1
                } else if t.contains("free") {
                    2
                } else {
                    3
                }
            };

            if requires_ultra {
                let tier_cmp =
                    tier_priority(&a.subscription_tier).cmp(&tier_priority(&b.subscription_tier));
                if tier_cmp != Ordering::Equal {
                    return tier_cmp;
                }
            }

            let quota_a = a.remaining_quota.unwrap_or(0);
            let quota_b = b.remaining_quota.unwrap_or(0);
            quota_b.cmp(&quota_a)
        }

        let ultra_high =
            create_test_token("ultra_high@test.com", Some("ULTRA"), 1.0, None, Some(80));
        let ultra_low = create_test_token("ultra_low@test.com", Some("ULTRA"), 1.0, None, Some(20));

        // Opus 4.6: 同为 Ultra，高quota优先
        assert_eq!(
            compare_tokens_for_model(&ultra_high, &ultra_low, "claude-opus-4-6"),
            Ordering::Less, // ultra_high 排在前面
            "Among Ultra accounts, higher quota should come first"
        );
    }

    /// 测试完整排序场景：混合account池
    #[test]
    fn test_full_sorting_mixed_accounts() {
        fn sort_tokens_for_model(tokens: &mut Vec<ProxyToken>, target_model: &str) {
            const ULTRA_REQUIRED_MODELS: &[&str] = &["claude-opus-4-6", "claude-opus-4-5", "opus"];
            let requires_ultra = {
                let lower = target_model.to_lowercase();
                ULTRA_REQUIRED_MODELS.iter().any(|m| lower.contains(m))
            };

            tokens.sort_by(|a, b| {
                let tier_priority = |tier: &Option<String>| {
                    let t = tier.as_deref().unwrap_or("").to_lowercase();
                    if t.contains("ultra") {
                        0
                    } else if t.contains("pro") {
                        1
                    } else if t.contains("free") {
                        2
                    } else {
                        3
                    }
                };

                if requires_ultra {
                    let tier_cmp = tier_priority(&a.subscription_tier)
                        .cmp(&tier_priority(&b.subscription_tier));
                    if tier_cmp != Ordering::Equal {
                        return tier_cmp;
                    }
                }

                let quota_a = a.remaining_quota.unwrap_or(0);
                let quota_b = b.remaining_quota.unwrap_or(0);
                let quota_cmp = quota_b.cmp(&quota_a);
                if quota_cmp != Ordering::Equal {
                    return quota_cmp;
                }

                if !requires_ultra {
                    let tier_cmp = tier_priority(&a.subscription_tier)
                        .cmp(&tier_priority(&b.subscription_tier));
                    if tier_cmp != Ordering::Equal {
                        return tier_cmp;
                    }
                }

                Ordering::Equal
            });
        }

        // 创建混合account池
        let ultra_high =
            create_test_token("ultra_high@test.com", Some("ULTRA"), 1.0, None, Some(80));
        let ultra_low = create_test_token("ultra_low@test.com", Some("ULTRA"), 1.0, None, Some(20));
        let pro_high = create_test_token("pro_high@test.com", Some("PRO"), 1.0, None, Some(90));
        let pro_low = create_test_token("pro_low@test.com", Some("PRO"), 1.0, None, Some(30));
        let free = create_test_token("free@test.com", Some("FREE"), 1.0, None, Some(100));

        // 高端model (Opus 4.6) 排序
        let mut tokens_opus = vec![
            pro_high.clone(),
            free.clone(),
            ultra_low.clone(),
            pro_low.clone(),
            ultra_high.clone(),
        ];
        sort_tokens_for_model(&mut tokens_opus, "claude-opus-4-6");

        let emails_opus: Vec<&str> = tokens_opus.iter().map(|t| t.email.as_str()).collect();
        // 期望顺序: Ultra(高quota) > Ultra(低quota) > Pro(高quota) > Pro(低quota) > Free
        assert_eq!(
            emails_opus,
            vec![
                "ultra_high@test.com",
                "ultra_low@test.com",
                "pro_high@test.com",
                "pro_low@test.com",
                "free@test.com"
            ],
            "Opus 4.6 should sort Ultra first, then by quota within each tier"
        );

        // 普通model (Sonnet) 排序
        let mut tokens_sonnet = vec![
            pro_high.clone(),
            free.clone(),
            ultra_low.clone(),
            pro_low.clone(),
            ultra_high.clone(),
        ];
        sort_tokens_for_model(&mut tokens_sonnet, "claude-sonnet-4-5");

        let emails_sonnet: Vec<&str> = tokens_sonnet.iter().map(|t| t.email.as_str()).collect();
        // 期望顺序: Free(100%) > Pro(90%) > Ultra(80%) > Pro(30%) > Ultra(20%) - 按quota优先
        assert_eq!(
            emails_sonnet,
            vec![
                "free@test.com",
                "pro_high@test.com",
                "ultra_high@test.com",
                "pro_low@test.com",
                "ultra_low@test.com"
            ],
            "Sonnet should sort by quota first, then by tier as tiebreaker"
        );
    }
}
