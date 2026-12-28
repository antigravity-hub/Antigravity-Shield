// Antigravity Shield — AI Proxy & Fleet Management Engine
// Repository: https://github.com/antigravity-hub/Antigravity-Shield

use crate::models::AppConfig;
use crate::modules::{account, config, logger, migration, proxy_db, security_db, token_stats};
use crate::proxy::TokenManager;
use axum::{
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Json, Response},
    routing::{any, delete, get, post},
    Router,
};
use dashmap::DashSet;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::{oneshot, watch, RwLock};
use tracing::{debug, error};

// [MODERNIZED M1] 全局待重新加载与待Delete account队列 (Lock-free concurrent DashSet)
// 替换原有的 std::sync::RwLock，彻底杜绝 Tokio 异步工作线程阻塞与死锁隐患
static PENDING_RELOAD_ACCOUNTS: OnceLock<DashSet<String>> = OnceLock::new();
static PENDING_DELETE_ACCOUNTS: OnceLock<DashSet<String>> = OnceLock::new();

fn get_pending_reload_accounts() -> &'static DashSet<String> {
    PENDING_RELOAD_ACCOUNTS.get_or_init(DashSet::new)
}

fn get_pending_delete_accounts() -> &'static DashSet<String> {
    PENDING_DELETE_ACCOUNTS.get_or_init(DashSet::new)
}

/// 触发account重新加载信号（供 update_account_quota 调用，none锁非阻塞）
pub fn trigger_account_reload(account_id: &str) {
    get_pending_reload_accounts().insert(account_id.to_string());
    tracing::debug!(
        "[Quota] Queued account {} for TokenManager reload",
        account_id
    );
}

/// 触发accountdelete信号 (Issue #1477，none锁非阻塞)
pub fn trigger_account_delete(account_id: &str) {
    get_pending_delete_accounts().insert(account_id.to_string());
    tracing::debug!("[Proxy] Queued account {} for cache removal", account_id);
}

/// Get: 并清empty待重新加载的account列表（供 TokenManager 调用，none锁快速排empty）
pub fn take_pending_reload_accounts() -> Vec<String> {
    let pending = get_pending_reload_accounts();
    if pending.is_empty() {
        return Vec::new();
    }
    let mut accounts = Vec::new();
    pending.retain(|account| {
        accounts.push(account.clone());
        false
    });
    if !accounts.is_empty() {
        tracing::debug!(
            "[Quota] Taking {} pending accounts for reload",
            accounts.len()
        );
    }
    accounts
}

/// Get: 并清empty待delete的account列表（供 TokenManager 调用，none锁快速排empty）
pub fn take_pending_delete_accounts() -> Vec<String> {
    let pending = get_pending_delete_accounts();
    if pending.is_empty() {
        return Vec::new();
    }
    let mut accounts = Vec::new();
    pending.retain(|account| {
        accounts.push(account.clone());
        false
    });
    if !accounts.is_empty() {
        tracing::debug!(
            "[Proxy] Taking {} pending accounts for deletion",
            accounts.len()
        );
    }
    accounts
}

/// Axum 应用status
#[derive(Clone)]
pub struct AppState {
    pub token_manager: Arc<TokenManager>,
    pub custom_mapping: Arc<tokio::sync::RwLock<std::collections::HashMap<String, String>>>,
    pub request_timeout: u64, // API request超时(s)
    #[allow(dead_code)]
    pub thought_signature_map: Arc<tokio::sync::Mutex<std::collections::HashMap<String, String>>>, // 思维链签名映射 (ID -> Signature)
    #[allow(dead_code)]
    pub upstream_proxy: Arc<tokio::sync::RwLock<crate::proxy::config::UpstreamProxyConfig>>,
    pub upstream: Arc<crate::proxy::upstream::client::UpstreamClient>,
    pub zai: Arc<RwLock<crate::proxy::ZaiConfig>>,
    pub provider_rr: Arc<AtomicUsize>,
    pub zai_vision_mcp: Arc<crate::proxy::zai_vision_mcp::ZaiVisionMcpState>,
    pub monitor: Arc<crate::proxy::monitor::ProxyMonitor>,
    pub experimental: Arc<RwLock<crate::proxy::config::ExperimentalConfig>>,
    pub debug_logging: Arc<RwLock<crate::proxy::config::DebugLoggingConfig>>,
    pub switching: Arc<RwLock<bool>>, // [NEW] account切换status，用于防止并发切换
    pub integration: crate::modules::integration::SystemManager, // [NEW] 系统集成层实现
    pub account_service: Arc<crate::modules::account_service::AccountService>, // [NEW] account管理service层
    pub security: Arc<RwLock<crate::proxy::ProxySecurityConfig>>,              // [NEW] 安全configstatus
    pub cloudflared_state: Arc<crate::commands::cloudflared::CloudflaredState>, // [NEW] Cloudflared 插件status
    pub is_running: Arc<RwLock<bool>>, // [NEW] 运行status标识
    pub port: u16,                     // [NEW] 本地监听端口 (v4.0.8 修复)
    pub proxy_pool_state: Arc<tokio::sync::RwLock<crate::proxy::config::ProxyPoolConfig>>, // [FIX Web Mode]
    pub proxy_pool_manager: Arc<crate::proxy::proxy_pool::ProxyPoolManager>, // [FIX Web Mode]
    pub only_raw_quota_models: Arc<tokio::sync::RwLock<bool>>, // [NEW] 是否只暴露真实quotamodel
    pub image_scheduler: Arc<ImageScheduler>,
}

#[derive(Default)]
struct ImageAccountState {
    enabled: bool,
    in_use: usize,
}

#[derive(Default)]
struct ImageSchedulerState {
    accounts: HashMap<String, ImageAccountState>,
}

pub struct ImageScheduler {
    per_account_concurrency: usize,
    state: Mutex<ImageSchedulerState>,
    change_tx: watch::Sender<u64>,
}

pub struct ImagePermit {
    account_id: String,
    scheduler: Arc<ImageScheduler>,
}

impl Drop for ImagePermit {
    fn drop(&mut self) {
        let mut state = self
            .scheduler
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let remove_account = if let Some(account) = state.accounts.get_mut(&self.account_id) {
            account.in_use = account.in_use.saturating_sub(1);
            !account.enabled && account.in_use == 0
        } else {
            false
        };
        if remove_account {
            state.accounts.remove(&self.account_id);
        }
        drop(state);
        self.scheduler.notify_change();
    }
}

impl ImageScheduler {
    fn new(account_ids: Vec<String>, per_account_concurrency: usize) -> Arc<Self> {
        let (change_tx, _change_rx) = watch::channel(0);
        let scheduler = Arc::new(Self {
            per_account_concurrency,
            state: Mutex::new(ImageSchedulerState::default()),
            change_tx,
        });
        scheduler.sync_accounts(account_ids);
        scheduler
    }

    fn notify_change(&self) {
        self.change_tx.send_modify(|generation| {
            *generation = generation.wrapping_add(1);
        });
    }

    pub(crate) fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.change_tx.subscribe()
    }

    pub(crate) fn try_acquire(self: &Arc<Self>, account_id: &str) -> Option<ImagePermit> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let account = state.accounts.get_mut(account_id)?;
        if !account.enabled || account.in_use >= self.per_account_concurrency {
            return None;
        }

        account.in_use += 1;
        Some(ImagePermit {
            account_id: account_id.to_string(),
            scheduler: self.clone(),
        })
    }

    pub(crate) fn sync_accounts(&self, account_ids: Vec<String>) {
        let enabled_accounts: HashSet<String> = account_ids.into_iter().collect();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let old_enabled_count = state
            .accounts
            .values()
            .filter(|account| account.enabled)
            .count();

        for (account_id, account) in &mut state.accounts {
            account.enabled = enabled_accounts.contains(account_id);
        }
        for account_id in &enabled_accounts {
            state
                .accounts
                .entry(account_id.clone())
                .or_default()
                .enabled = true;
        }
        state
            .accounts
            .retain(|_, account| account.enabled || account.in_use > 0);

        let new_enabled_count = enabled_accounts.len();
        drop(state);
        self.notify_change();

        if old_enabled_count != new_enabled_count {
            tracing::info!(
                account_count = new_enabled_count,
                per_account_concurrency = self.per_account_concurrency,
                "Image scheduler capacity updated"
            );
        }
    }

    fn available_slots(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .accounts
            .values()
            .filter(|account| account.enabled)
            .map(|account| self.per_account_concurrency.saturating_sub(account.in_use))
            .sum()
    }

    #[cfg(test)]
    fn in_use_for(&self, account_id: &str) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .accounts
            .get(account_id)
            .map_or(0, |account| account.in_use)
    }
}

fn build_image_scheduler(
    account_ids: Vec<String>,
    per_account_concurrency: usize,
) -> Arc<ImageScheduler> {
    ImageScheduler::new(account_ids, per_account_concurrency)
}

// 为 AppState 实现 FromRef，以便中间件提取 security status
impl axum::extract::FromRef<AppState> for Arc<RwLock<crate::proxy::ProxySecurityConfig>> {
    fn from_ref(state: &AppState) -> Self {
        state.security.clone()
    }
}

#[derive(Serialize)]
struct ErrorResponse {
    error: String,
}

#[derive(Serialize)]
struct AccountResponse {
    id: String,
    email: String,
    name: Option<String>,
    is_current: bool,
    disabled: bool,
    disabled_reason: Option<String>,
    disabled_at: Option<i64>,
    proxy_disabled: bool,
    proxy_disabled_reason: Option<String>,
    proxy_disabled_at: Option<i64>,
    protected_models: Vec<String>,
    live_limited_models: HashMap<String, crate::models::account::LiveLimitStatus>,
    /// [NEW] 403 validate阻止status
    validation_blocked: bool,
    validation_blocked_until: Option<i64>,
    validation_blocked_reason: Option<String>,
    quota: Option<QuotaResponse>,
    device_bound: bool,
    last_used: i64,
}

#[derive(Serialize)]
struct QuotaResponse {
    models: Vec<ModelQuota>,
    last_updated: i64,
    subscription_tier: Option<String>,
    is_forbidden: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    quota_groups: Option<Vec<QuotaGroupDto>>,
}

#[derive(Serialize)]
struct ModelQuota {
    name: String,
    percentage: i32,
    reset_time: String,
}

#[derive(Serialize)]
struct QuotaGroupDto {
    display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    buckets: Vec<QuotaBucketDto>,
}

#[derive(Serialize)]
struct QuotaBucketDto {
    bucket_id: String,
    window: String,
    remaining_fraction: f64,
    reset_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
}

/// Map a model-side QuotaGroup to the API DTO.
fn quota_group_to_dto(g: &crate::models::quota::QuotaGroup) -> QuotaGroupDto {
    QuotaGroupDto {
        display_name: g.display_name.clone(),
        description: g.description.clone(),
        buckets: g
            .buckets
            .iter()
            .map(|b| QuotaBucketDto {
                bucket_id: b.bucket_id.clone(),
                window: b.window.clone(),
                remaining_fraction: b.remaining_fraction,
                reset_time: b.reset_time.clone(),
                display_name: b.display_name.clone(),
                description: b.description.clone(),
            })
            .collect(),
    }
}

#[derive(Serialize)]
struct AccountListResponse {
    accounts: Vec<AccountResponse>,
    current_account_id: Option<String>,
}

fn to_account_response(
    account: &crate::models::account::Account,
    current_id: &Option<String>,
) -> AccountResponse {
    AccountResponse {
        id: account.id.clone(),
        email: account.email.clone(),
        name: account.name.clone(),
        is_current: current_id.as_ref() == Some(&account.id),
        disabled: account.disabled,
        disabled_reason: account.disabled_reason.clone(),
        disabled_at: account.disabled_at,
        proxy_disabled: account.proxy_disabled,
        proxy_disabled_reason: account.proxy_disabled_reason.clone(),
        proxy_disabled_at: account.proxy_disabled_at,
        protected_models: account.protected_models.iter().cloned().collect(),
        live_limited_models: account.live_limited_models.clone(),
        quota: account.quota.as_ref().map(|q| QuotaResponse {
            models: q
                .models
                .iter()
                .map(|m| ModelQuota {
                    name: m.name.clone(),
                    percentage: m.percentage,
                    reset_time: m.reset_time.clone(),
                })
                .collect(),
            last_updated: q.last_updated,
            subscription_tier: q.subscription_tier.clone(),
            is_forbidden: q.is_forbidden,
            quota_groups: q
                .quota_groups
                .as_ref()
                .map(|groups| groups.iter().map(quota_group_to_dto).collect()),
        }),
        device_bound: account.device_profile.is_some(),
        last_used: account.last_used,
        validation_blocked: account.validation_blocked,
        validation_blocked_until: account.validation_blocked_until,
        validation_blocked_reason: account.validation_blocked_reason.clone(),
    }
}

/// Axum service器实例
#[derive(Clone)]
pub struct AxumServer {
    shutdown_tx: Arc<tokio::sync::Mutex<Option<oneshot::Sender<()>>>>,
    custom_mapping: Arc<tokio::sync::RwLock<std::collections::HashMap<String, String>>>,
    proxy_state: Arc<tokio::sync::RwLock<crate::proxy::config::UpstreamProxyConfig>>,
    upstream: Arc<crate::proxy::upstream::client::UpstreamClient>,
    security_state: Arc<RwLock<crate::proxy::ProxySecurityConfig>>,
    zai_state: Arc<RwLock<crate::proxy::ZaiConfig>>,
    experimental: Arc<RwLock<crate::proxy::config::ExperimentalConfig>>,
    debug_logging: Arc<RwLock<crate::proxy::config::DebugLoggingConfig>>,
    #[allow(dead_code)] // 预留给 cloudflared 运行status查询与后续控制
    pub cloudflared_state: Arc<crate::commands::cloudflared::CloudflaredState>,
    pub is_running: Arc<RwLock<bool>>,
    pub token_manager: Arc<TokenManager>, // [NEW] 暴露出 TokenManager 供反代service复用
    pub proxy_pool_state: Arc<tokio::sync::RwLock<crate::proxy::config::ProxyPoolConfig>>, // [NEW] 代理池configstatus
    pub proxy_pool_manager: Arc<crate::proxy::proxy_pool::ProxyPoolManager>, // [NEW] 暴露代理池管理器供命令调用
    pub only_raw_quota_models: Arc<tokio::sync::RwLock<bool>>,
}


async fn target_platform_middleware(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let target = req
        .headers()
        .get("x-antigravity-target")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "platform".to_string());
    crate::proxy::token_manager::CURRENT_TARGET_ENV
        .scope(target, async move { next.run(req).await })
        .await
}

async fn target_ide_middleware(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let target = req
        .headers()
        .get("x-antigravity-target")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "ide".to_string());
    crate::proxy::token_manager::CURRENT_TARGET_ENV
        .scope(target, async move { next.run(req).await })
        .await
}

impl AxumServer {
    pub async fn update_only_raw_quota_models(&self, only_raw: bool) {
        let mut r = self.only_raw_quota_models.write().await;
        *r = only_raw;
        tracing::debug!("only_raw_quota_models 已update: {}", only_raw);
    }

    pub async fn update_mapping(&self, config: &crate::proxy::config::ProxyConfig) {
        {
            let mut m = self.custom_mapping.write().await;
            *m = config.custom_mapping.clone();
        }
        tracing::debug!("model映射 (Custom) 已全量热update");
    }

    /// Update: 代理config
    pub async fn update_proxy(&self, new_config: crate::proxy::config::UpstreamProxyConfig) {
        {
            let mut proxy = self.proxy_state.write().await;
            *proxy = new_config.clone();
        }
        // [HOT-RELOAD] Rebuild default HTTP client with new upstream proxy
        self.upstream.rebuild_default_client(Some(new_config)).await;
        // Stale per-proxy clients may also be affected (e.g. fallback path)
        self.upstream.clear_client_cache();
        tracing::info!("Upstream proxy config hot-reloaded");
    }

    /// Update: 代理池config
    pub async fn update_proxy_pool(&self, new_config: crate::proxy::config::ProxyPoolConfig) {
        {
            let mut pool = self.proxy_pool_state.write().await;
            *pool = new_config;
        }
        // [HOT-RELOAD] Re-sync in-memory account↔proxy bindings from the new config
        self.proxy_pool_manager.sync_bindings_from_config().await;
        // [HOT-RELOAD] Drop cached per-proxy HTTP clients so they rebuild with new URLs/credentials
        self.upstream.clear_client_cache();
        tracing::info!("Proxy pool config hot-reloaded");
    }

    pub async fn update_security(&self, config: &crate::proxy::config::ProxyConfig) {
        let mut sec = self.security_state.write().await;
        *sec = crate::proxy::ProxySecurityConfig::from_proxy_config(config);
        tracing::info!("反代service安全config已热update");
    }

    pub async fn update_zai(&self, config: &crate::proxy::config::ProxyConfig) {
        let mut zai = self.zai_state.write().await;
        *zai = config.zai.clone();
        tracing::info!("z.ai config已热update");
    }

    pub async fn update_experimental(&self, config: &crate::proxy::config::ProxyConfig) {
        let mut exp = self.experimental.write().await;
        *exp = config.experimental.clone();
        tracing::info!("实验性config已热update");
    }

    pub async fn update_debug_logging(&self, config: &crate::proxy::config::ProxyConfig) {
        let mut dbg_cfg = self.debug_logging.write().await;
        *dbg_cfg = config.debug_logging.clone();
        tracing::info!("调试日志config已热update");
    }

    pub async fn update_user_agent(&self, config: &crate::proxy::config::ProxyConfig) {
        self.upstream
            .set_user_agent_override(config.user_agent_override.clone())
            .await;
        tracing::info!("User-Agent config已热update: {:?}", config.user_agent_override);
    }

    pub async fn set_running(&self, running: bool) {
        let mut r = self.is_running.write().await;
        *r = running;
        tracing::info!("反代service运行statusupdate为: {}", running);
    }

    /// 启动 Axum service器
    pub async fn start(
        host: String,
        port: u16,
        token_manager: Arc<TokenManager>,
        custom_mapping: std::collections::HashMap<String, String>,
        request_timeout: u64,
        upstream_proxy: crate::proxy::config::UpstreamProxyConfig,
        user_agent_override: Option<String>,
        security_config: crate::proxy::ProxySecurityConfig,
        zai_config: crate::proxy::ZaiConfig,
        monitor: Arc<crate::proxy::monitor::ProxyMonitor>,
        experimental_config: crate::proxy::config::ExperimentalConfig,
        debug_logging: crate::proxy::config::DebugLoggingConfig,

        integration: crate::modules::integration::SystemManager,
        cloudflared_state: Arc<crate::commands::cloudflared::CloudflaredState>,
        proxy_pool_config: crate::proxy::config::ProxyPoolConfig, // [NEW]
        only_raw_quota_models: bool,
        image_scheduler_config: crate::proxy::config::ImageSchedulerConfig,
    ) -> Result<(Self, tokio::task::JoinHandle<()>), String> {
        Self::start_with_web_fallback(
            host,
            port,
            token_manager,
            custom_mapping,
            request_timeout,
            upstream_proxy,
            user_agent_override,
            security_config,
            zai_config,
            monitor,
            experimental_config,
            debug_logging,
            integration,
            cloudflared_state,
            proxy_pool_config,
            only_raw_quota_models,
            image_scheduler_config,
            None,
        )
        .await
    }

    /// Start the Axum server with an optional custom fallback router (e.g. embedded Web UI assets).
    pub async fn start_with_web_fallback(
        host: String,
        port: u16,
        token_manager: Arc<TokenManager>,
        custom_mapping: std::collections::HashMap<String, String>,
        request_timeout: u64,
        upstream_proxy: crate::proxy::config::UpstreamProxyConfig,
        user_agent_override: Option<String>,
        security_config: crate::proxy::ProxySecurityConfig,
        zai_config: crate::proxy::ZaiConfig,
        monitor: Arc<crate::proxy::monitor::ProxyMonitor>,
        experimental_config: crate::proxy::config::ExperimentalConfig,
        debug_logging: crate::proxy::config::DebugLoggingConfig,

        integration: crate::modules::integration::SystemManager,
        cloudflared_state: Arc<crate::commands::cloudflared::CloudflaredState>,
        proxy_pool_config: crate::proxy::config::ProxyPoolConfig, // [NEW]
        only_raw_quota_models: bool,
        image_scheduler_config: crate::proxy::config::ImageSchedulerConfig,
        web_fallback: Option<Router>,
    ) -> Result<(Self, tokio::task::JoinHandle<()>), String> {
        let custom_mapping_state = Arc::new(tokio::sync::RwLock::new(custom_mapping));
        let proxy_state = Arc::new(tokio::sync::RwLock::new(upstream_proxy.clone()));
        let proxy_pool_state = Arc::new(tokio::sync::RwLock::new(proxy_pool_config));
        let proxy_pool_manager =
            crate::proxy::proxy_pool::init_global_proxy_pool(proxy_pool_state.clone());

        // Start health check loop
        proxy_pool_manager.clone().start_health_check_loop();
        let security_state = Arc::new(RwLock::new(security_config));
        let zai_state = Arc::new(RwLock::new(zai_config));
        let provider_rr = Arc::new(AtomicUsize::new(0));
        let zai_vision_mcp_state = Arc::new(crate::proxy::zai_vision_mcp::ZaiVisionMcpState::new());
        let experimental_state = Arc::new(RwLock::new(experimental_config));
        let debug_logging_state = Arc::new(RwLock::new(debug_logging));
        let is_running_state = Arc::new(RwLock::new(false));

        let only_raw_quota_models_state = Arc::new(tokio::sync::RwLock::new(only_raw_quota_models));
        let image_account_ids = token_manager.enabled_account_ids();
        let image_account_count = image_account_ids.len();
        let image_scheduler = build_image_scheduler(
            image_account_ids,
            image_scheduler_config.per_account_concurrency,
        );
        token_manager.register_image_scheduler(&image_scheduler);
        tracing::info!(
            account_count = image_account_count,
            per_account_concurrency = image_scheduler_config.per_account_concurrency,
            capacity = image_scheduler.available_slots(),
            "Image scheduler initialized"
        );

        let state = AppState {
            token_manager: token_manager.clone(),
            custom_mapping: custom_mapping_state.clone(),
            request_timeout,
            thought_signature_map: Arc::new(tokio::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
            upstream_proxy: proxy_state.clone(),
            upstream: {
                let u = Arc::new(crate::proxy::upstream::client::UpstreamClient::new(
                    Some(upstream_proxy.clone()),
                    Some(proxy_pool_manager.clone()),
                ));
                // Initialize:  User-Agent 覆盖
                if user_agent_override.is_some() {
                    u.set_user_agent_override(user_agent_override).await;
                }
                u
            },
            zai: zai_state.clone(),
            provider_rr: provider_rr.clone(),
            zai_vision_mcp: zai_vision_mcp_state,
            monitor: monitor.clone(),
            experimental: experimental_state.clone(),
            debug_logging: debug_logging_state.clone(),
            switching: Arc::new(RwLock::new(false)),
            integration: integration.clone(),
            account_service: Arc::new(crate::modules::account_service::AccountService::new(
                integration.clone(),
            )),
            security: security_state.clone(),
            cloudflared_state: cloudflared_state.clone(),
            is_running: is_running_state.clone(),
            port,
            proxy_pool_state: proxy_pool_state.clone(),
            proxy_pool_manager: proxy_pool_manager.clone(),
            only_raw_quota_models: only_raw_quota_models_state.clone(),
            image_scheduler,
        };

        // 构建路由 - 使用新架构的 handlers！
        use crate::proxy::handlers;
        use crate::proxy::middleware::{
            admin_auth_middleware, auth_middleware, cors_layer, ip_filter_middleware,
            monitor_middleware, service_status_middleware,
        };

        // 1. 构建主 AI 代理路由 (遵循 auth_mode config)
        let proxy_routes = Router::new()
            .route("/health", get(health_check_handler))
            .route("/healthz", get(health_check_handler))
            // Toolchain & Compatibility Probes (llama.cpp / vLLM / Hermes Agent)
            .route("/props", get(handlers::common::handle_toolchain_props))
            .route("/v1/props", get(handlers::common::handle_toolchain_props))
            .route("/version", get(handlers::common::handle_toolchain_version))
            .route("/v1/version", get(handlers::common::handle_toolchain_version))
            // Shield Proprietary Introspection Endpoints
            .route("/shield/context", get(handlers::common::handle_shield_context))
            .route("/v1/shield/context", get(handlers::common::handle_shield_context))
            // OpenAI Protocol
            .route("/v1/models", get(handlers::openai::handle_list_models))
            .route("/v1/models/:model", get(handlers::openai::handle_get_model))
            .route(
                "/v1/chat/completions",
                post(handlers::openai::handle_chat_completions),
            )
            .route(
                "/v1/completions",
                post(handlers::openai::handle_completions),
            )
            .route(
                "/v1/responses",
                post(handlers::openai::handle_completions)
                    .get(handlers::openai::handle_responses_websocket),
            ) // Compatibility Codex CLI
            .route("/responses", post(handlers::openai::handle_completions))
            .route(
                "/responses/compact",
                post(handlers::openai::handle_completions),
            )
            .route(
                "/v1/images/generations",
                post(handlers::openai::handle_images_generations),
            ) // 图像生成 API
            .route(
                "/v1/images/edits",
                post(handlers::openai::handle_images_edits),
            ) // 图像编辑 API
            .route(
                "/v1/audio/transcriptions",
                post(handlers::audio::handle_audio_transcription),
            ) // 音频转录 API
            // Claude Protocol
            .route("/v1/messages", post(handlers::claude::handle_messages))
            .route(
                "/v1/messages/count_tokens",
                post(handlers::claude::handle_count_tokens),
            )
            .route(
                "/v1/models/claude",
                get(handlers::claude::handle_list_models),
            )
            // z.ai MCP (optional reverse-proxy)
            .route(
                "/mcp/web_search_prime/mcp",
                any(handlers::mcp::handle_web_search_prime),
            )
            .route("/mcp/web_reader/mcp", any(handlers::mcp::handle_web_reader))
            .route(
                "/mcp/zai-mcp-server/mcp",
                any(handlers::mcp::handle_zai_mcp_server),
            )
            // Gemini Protocol (Native)
            .route("/v1beta/models", get(handlers::gemini::handle_list_models))
            // Handle both GET (get info) and POST (generateContent with colon) at the same route
            .route(
                "/v1beta/models/:model",
                get(handlers::gemini::handle_get_model).post(handlers::gemini::handle_generate),
            )
            .route(
                "/v1beta/models/:model/countTokens",
                post(handlers::gemini::handle_count_tokens),
            ) // Specific route priority
            .route(
                "/v1/models/detect",
                post(handlers::common::handle_detect_model),
            )
            .route("/internal/warmup", post(handlers::warmup::handle_warmup)) // 内部预热端点
            .route("/v1/api/event_logging/batch", post(silent_ok_handler))
            .route("/v1/api/event_logging", post(silent_ok_handler))
            // 应用 AI service特定的层
            // Note：Axum layer 执行顺序是从下往上（洋葱model）
            // request: ip_filter -> auth -> monitor -> handler
            // response: handler -> monitor -> auth -> ip_filter
            // monitor 需要在 auth 之后执行才能get UserTokenIdentity
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                monitor_middleware,
            ))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                auth_middleware,
            ))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                ip_filter_middleware,
            ));

        // 1.5 构建 Toolkit 专用双向通信路由 (支持 /toolkit/* 及 /api/toolkit/* 双路径)
        let toolkit_routes = Router::new()
            .route("/heartbeat", post(admin_toolkit_heartbeat))
            .route(
                "/commands/poll",
                get(admin_toolkit_poll_commands).post(admin_toolkit_poll_commands),
            )
            .route("/status", get(admin_toolkit_status))
            .route("/ides", get(admin_detect_installed_ides))
            .route("/install", post(admin_install_toolkit_to_ide))
            .route("/accounts", get(admin_list_accounts))
            .route("/switch", post(admin_switch_account))
            .route("/refresh", post(admin_refresh_all_quotas))
            .route(
                "/accounts/:accountId/refresh",
                post(admin_refresh_account_by_id),
            )
            .route("/sync-active", post(admin_toolkit_sync_active))
            .route(
                "/argon-override",
                get(admin_toolkit_get_argon_override).post(admin_toolkit_set_argon_override),
            )
            .route("/watchtower", get(admin_toolkit_watchtower));

        // 2. 构建管理 API (强制鉴权)
        let admin_routes = Router::new()
            .route("/health", get(health_check_handler))
            .route(
                "/accounts",
                get(admin_list_accounts).post(admin_add_account),
            )
            .route("/accounts/current", get(admin_get_current_account))
            .route("/accounts/switch", post(admin_switch_account))
            .route("/accounts/refresh", post(admin_refresh_all_quotas))
            .route("/accounts/:accountId/refresh", post(admin_refresh_account_by_id))
            .route("/accounts/:accountId", delete(admin_delete_account))
            .route("/accounts/:accountId/bind-device", post(admin_bind_device))
            .route(
                "/accounts/:accountId/device-profiles",
                get(admin_get_device_profiles),
            )
            .route(
                "/accounts/:accountId/device-versions",
                get(admin_list_device_versions),
            )
            .route(
                "/accounts/device-preview",
                post(admin_preview_generate_profile),
            )
            .route(
                "/accounts/:accountId/bind-device-profile",
                post(admin_bind_device_profile_with_profile),
            )
            .route(
                "/accounts/restore-original",
                post(admin_restore_original_device),
            )
            .route(
                "/accounts/:accountId/device-versions/:versionId/restore",
                post(admin_restore_device_version),
            )
            .route(
                "/accounts/:accountId/device-versions/:versionId",
                delete(admin_delete_device_version),
            )
            .route("/accounts/import", post(admin_import_bulk_accounts))
            .route("/accounts/import/v1", post(admin_import_v1_accounts))
            .route("/accounts/import/db", post(admin_import_from_db))
            .route("/accounts/import/db-custom", post(admin_import_custom_db))
            .route("/accounts/sync/db", post(admin_sync_account_from_db))
            .route("/stats/summary", get(admin_get_token_stats_summary))
            .route("/stats/hourly", get(admin_get_token_stats_hourly))
            .route("/stats/daily", get(admin_get_token_stats_daily))
            .route("/stats/weekly", get(admin_get_token_stats_weekly))
            .route("/stats/accounts", get(admin_get_token_stats_by_account))
            .route("/stats/models", get(admin_get_token_stats_by_model))
            .route("/config", get(admin_get_config).post(admin_save_config))
            .route("/proxy/cli/status", post(admin_get_cli_sync_status))
            .route("/proxy/cli/sync", post(admin_execute_cli_sync))
            .route("/proxy/cli/restore", post(admin_execute_cli_restore))
            .route("/proxy/cli/config", post(admin_get_cli_config_content))
            .route(
                "/proxy/opencode/status",
                post(admin_get_opencode_sync_status),
            )
            .route("/proxy/opencode/sync", post(admin_execute_opencode_sync))
            .route(
                "/proxy/opencode/restore",
                post(admin_execute_opencode_restore),
            )
            .route("/proxy/opencode/clear", post(admin_execute_opencode_clear))
            .route(
                "/proxy/opencode/config",
                post(admin_get_opencode_config_content),
            )
            .route("/proxy/opencode/families", get(admin_get_opencode_families))
            .route("/proxy/droid/status", post(admin_get_droid_sync_status))
            .route("/proxy/droid/sync", post(admin_execute_droid_sync))
            .route("/proxy/droid/restore", post(admin_execute_droid_restore))
            .route("/proxy/droid/config", post(admin_get_droid_config_content))
            .route("/proxy/status", get(admin_get_proxy_status))
            .route("/proxy/pool/config", get(admin_get_proxy_pool_config))
            .route("/proxy/pool/bindings", get(admin_get_all_account_bindings))
            .route("/proxy/pool/bind", post(admin_bind_account_proxy))
            .route("/proxy/pool/unbind", post(admin_unbind_account_proxy))
            .route(
                "/proxy/pool/binding/:accountId",
                get(admin_get_account_proxy_binding),
            )
            .route(
                "/proxy/health-check/trigger",
                post(admin_trigger_proxy_health_check),
            )
            .route("/proxy/start", post(admin_start_proxy_service))
            .route("/proxy/stop", post(admin_stop_proxy_service))
            .route("/proxy/mapping", post(admin_update_model_mapping))
            .route("/proxy/api-key/generate", post(admin_generate_api_key))
            .route(
                "/proxy/session-bindings/clear",
                post(admin_clear_proxy_session_bindings),
            )
            .route("/proxy/rate-limits", delete(admin_clear_all_rate_limits))
            .route(
                "/proxy/rate-limits/:accountId",
                delete(admin_clear_rate_limit),
            )
            .route(
                "/proxy/preferred-account",
                get(admin_get_preferred_account).post(admin_set_preferred_account),
            )
            .route("/accounts/oauth/prepare", post(admin_prepare_oauth_url))
            .route("/accounts/oauth/start", post(admin_start_oauth_login))
            .route("/accounts/oauth/complete", post(admin_complete_oauth_login))
            .route("/accounts/oauth/cancel", post(admin_cancel_oauth_login))
            .route("/accounts/oauth/submit-code", post(admin_submit_oauth_code))
            .route("/accounts/oauth/clients", get(admin_list_oauth_clients))
            .route(
                "/accounts/oauth/client",
                get(admin_get_active_oauth_client).post(admin_set_active_oauth_client),
            )
            .route("/zai/models/fetch", post(admin_fetch_zai_models))
            .route(
                "/proxy/monitor/toggle",
                post(admin_set_proxy_monitor_enabled),
            )
            .route(
                "/proxy/cloudflared/status",
                get(admin_cloudflared_get_status),
            )
            .route(
                "/proxy/cloudflared/install",
                post(admin_cloudflared_install),
            )
            .route("/proxy/cloudflared/start", post(admin_cloudflared_start))
            .route("/proxy/cloudflared/stop", post(admin_cloudflared_stop))
            .route("/system/open-folder", post(admin_open_folder))
            .route("/proxy/stats", get(admin_get_proxy_stats))
            .route("/logs", get(admin_get_proxy_logs_filtered))
            .route("/logs/count", get(admin_get_proxy_logs_count_filtered))
            .route("/logs/clear", post(admin_clear_proxy_logs))
            .route("/logs/:logId", get(admin_get_proxy_log_detail))
            // Debug Console (Log Bridge)
            .route("/debug/enable", post(admin_enable_debug_console))
            .route("/debug/disable", post(admin_disable_debug_console))
            .route("/debug/enabled", get(admin_is_debug_console_enabled))
            .route("/debug/logs", get(admin_get_debug_console_logs))
            .route("/debug/logs/clear", post(admin_clear_debug_console_logs))
            .route("/stats/token/clear", post(admin_clear_token_stats))
            .route("/stats/token/hourly", get(admin_get_token_stats_hourly))
            .route("/stats/token/daily", get(admin_get_token_stats_daily))
            .route("/stats/token/weekly", get(admin_get_token_stats_weekly))
            .route(
                "/stats/token/by-account",
                get(admin_get_token_stats_by_account),
            )
            .route("/stats/token/summary", get(admin_get_token_stats_summary))
            .route("/stats/token/by-model", get(admin_get_token_stats_by_model))
            .route(
                "/stats/token/model-trend/hourly",
                get(admin_get_token_stats_model_trend_hourly),
            )
            .route(
                "/stats/token/model-trend/daily",
                get(admin_get_token_stats_model_trend_daily),
            )
            .route(
                "/stats/token/account-trend/hourly",
                get(admin_get_token_stats_account_trend_hourly),
            )
            .route(
                "/stats/token/account-trend/daily",
                get(admin_get_token_stats_account_trend_daily),
            )
            .route("/accounts/bulk-delete", post(admin_delete_accounts))
            .route("/accounts/export", post(admin_export_accounts))
            .route("/accounts/reorder", post(admin_reorder_accounts))
            .route("/accounts/:accountId/quota", get(admin_fetch_account_quota))
            .route(
                "/accounts/:accountId/toggle-proxy",
                post(admin_toggle_proxy_status),
            )
            .route("/accounts/warmup", post(admin_warm_up_all_accounts))
            .route("/accounts/:accountId/warmup", post(admin_warm_up_account))
            .route("/system/data-dir", get(admin_get_data_dir_path))
            .route("/system/updates/settings", get(admin_get_update_settings))
            .route(
                "/system/updates/check-status",
                get(admin_should_check_updates),
            )
            .route("/system/updates/check", post(admin_check_for_updates))
            .route("/system/updates/touch", post(admin_update_last_check_time))
            .route("/system/updates/save", post(admin_save_update_settings))
            .route(
                "/system/autostart/status",
                get(admin_is_auto_launch_enabled),
            )
            .route("/system/autostart/toggle", post(admin_toggle_auto_launch))
            .route(
                "/system/http-api/settings",
                get(admin_get_http_api_settings).post(admin_save_http_api_settings),
            )
            .route("/system/antigravity/path", get(admin_get_antigravity_path))
            .route("/system/antigravity/args", get(admin_get_antigravity_args))
            .route("/system/cache/clear", post(admin_clear_antigravity_cache))
            .route(
                "/system/cache/paths",
                get(admin_get_antigravity_cache_paths),
            )
            .route("/system/logs/clear-cache", post(admin_clear_log_cache))
            // Antigravity Toolkit & IDE Integration (Mounted under /api/toolkit/*)
            .nest("/toolkit", toolkit_routes.clone())
            .route("/switch", post(admin_switch_account))
            // Security / IP Monitoring
            .route("/security/logs", get(admin_get_ip_access_logs))
            .route("/security/logs/clear", post(admin_clear_ip_access_logs))
            .route("/security/stats", get(admin_get_ip_stats))
            .route("/security/token-stats", get(admin_get_ip_token_stats)) // For IP Token usage
            .route(
                "/security/blacklist",
                get(admin_get_ip_blacklist)
                    .post(admin_add_ip_to_blacklist)
                    .delete(admin_remove_ip_from_blacklist),
            )
            .route("/security/blacklist/clear", post(admin_clear_ip_blacklist))
            .route(
                "/security/blacklist/check",
                get(admin_check_ip_in_blacklist),
            )
            .route(
                "/security/whitelist",
                get(admin_get_ip_whitelist)
                    .post(admin_add_ip_to_whitelist)
                    .delete(admin_remove_ip_from_whitelist),
            )
            .route("/security/whitelist/clear", post(admin_clear_ip_whitelist))
            .route(
                "/security/whitelist/check",
                get(admin_check_ip_in_whitelist),
            )
            .route(
                "/security/config",
                get(admin_get_security_config).post(admin_update_security_config),
            )
            // User Tokens
            .route(
                "/user-tokens",
                get(admin_list_user_tokens).post(admin_create_user_token),
            )
            .route("/user-tokens/summary", get(admin_get_user_token_summary))
            .route("/user-tokens/:id/renew", post(admin_renew_user_token))
            .route(
                "/user-tokens/:id",
                delete(admin_delete_user_token).patch(admin_update_user_token),
            )
            // OAuth (Web) - Admin 接口
            .route("/auth/url", get(admin_prepare_oauth_url_web))
            // 应用管理特定鉴权层 (强制校验)
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                admin_auth_middleware,
            ));

        // 3. 整合并应用全局层
        // 从环境变量读取 body 大小限制，default 50MB
        let max_body_size: usize = std::env::var("ABV_MAX_BODY_SIZE")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(100 * 1024 * 1024); // default 100MB
        tracing::info!("Request body size limit: {} MB", max_body_size / 1024 / 1024);

        let toolkit_routes_with_auth = toolkit_routes
            .clone()
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                admin_auth_middleware,
            ));

        let root_account_routes = Router::new()
            .route("/switch", post(admin_switch_account))
            .route("/refresh", post(admin_refresh_all_quotas))
            .route("/:accountId/refresh", post(admin_refresh_account_by_id))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                admin_auth_middleware,
            ));

        let app = Router::new()
            .nest("/api", admin_routes)
            .nest("/toolkit", toolkit_routes_with_auth)
            .nest("/accounts", root_account_routes)
            .route("/switch", post(admin_switch_account))
            .merge(proxy_routes)
            // 公开路由 (none需鉴权)
            .route("/auth/callback", get(handle_oauth_callback))
            // Antigravity Remote Mobile View & Chat Endpoints
            .route("/mobile-view", get(handle_mobile_view))
            .route("/api/mobile-sessions", get(handle_get_mobile_sessions))
            .route(
                "/api/mobile-sessions/:sessionId",
                get(handle_get_mobile_session_detail),
            )
            .route("/api/mobile-chat", post(handle_mobile_chat_submit))
            // 应用全局监控与status层 (外层)
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                service_status_middleware,
            ))
            .layer(cors_layer())
            .layer(DefaultBodyLimit::max(max_body_size)) // 放宽 body 大小限制
            .with_state(state.clone());

        // Static file hosting for Headless/Docker/Web UI mode (no WebKitGTK required)
        let app = if let Some(fallback_router) = web_fallback {
            tracing::info!("Serving Web UI static assets from embedded bundle");
            app.fallback_service(fallback_router)
        } else if let Some(dist_path) = crate::constants::resolve_web_dist_dir(None) {
            let index_html = dist_path.join("index.html");
            tracing::info!("Serving Web UI static assets from: {}", dist_path.display());
            app.fallback_service(
                tower_http::services::ServeDir::new(&dist_path)
                    .fallback(tower_http::services::ServeFile::new(index_html)),
            )
        } else {
            tracing::warn!(
                "Web UI static dist/ directory not found (set ABV_DIST_PATH or pass --web-dir to enable browser dashboard)"
            );
            app
        };

        // 绑定地址 (支持智能动态故障转移与端口冲突自愈)
        let mut actual_port = port;
        let mut listener_opt = None;
        let mut candidate_ports = vec![port];
        if port == 8045 {
            candidate_ports.extend_from_slice(&[8046, 8047, 8048, 8765, 8766]);
        } else {
            candidate_ports.extend_from_slice(&[port + 1, port + 2, 8045, 8765]);
        }

        for p in candidate_ports {
            let try_addr = format!("{}:{}", host, p);
            match tokio::net::TcpListener::bind(&try_addr).await {
                Ok(l) => {
                    actual_port = p;
                    listener_opt = Some((try_addr, l));
                    break;
                }
                Err(e) => {
                    tracing::warn!("Failed to bind {} (trying fallback port): {}", try_addr, e);
                }
            }
        }

        let (addr, listener) = listener_opt
            .ok_or_else(|| format!("All candidate ports failed to bind (preferred port: {})", port))?;

        tracing::info!("Proxy gateway listening on http://{}", addr);

        // [Dual-Port Ingress Architecture]
        // Port 8765 is dedicated to Antigravity Platform.
        // Port 8766 is dedicated to Antigravity IDE.
        let mut companion_port: Option<u16> = None;
        let platform_target_port: u16 = 8765;
        let ide_target_port: u16 = 8766;

        if actual_port == platform_target_port {
            // Main listener is on 8765 (Platform). Bind 8766 for IDE.
            let app_ide = app.clone().layer(axum::middleware::from_fn(target_ide_middleware));
            if let Ok(l) = tokio::net::TcpListener::bind(format!("127.0.0.1:{}", ide_target_port)).await {
                companion_port = Some(ide_target_port);
                tracing::info!("🔒 [Dual-Port Ingress] Dedicated IDE proxy listening on http://127.0.0.1:{}", ide_target_port);
                tokio::spawn(async move {
                    let _ = axum::serve(l, app_ide).await;
                });
            } else {
                tracing::warn!("🔒 [Dual-Port Ingress] Port 8766 is busy, IDE proxy could not bind 8766 directly.");
            }
        } else if actual_port == ide_target_port {
            // Main listener is on 8766 (IDE). Bind 8765 for Platform.
            let app_platform = app.clone().layer(axum::middleware::from_fn(target_platform_middleware));
            if let Ok(l) = tokio::net::TcpListener::bind(format!("127.0.0.1:{}", platform_target_port)).await {
                companion_port = Some(platform_target_port);
                tracing::info!("🔒 [Dual-Port Ingress] Dedicated Platform proxy listening on http://127.0.0.1:{}", platform_target_port);
                tokio::spawn(async move {
                    let _ = axum::serve(l, app_platform).await;
                });
            }
        } else {
            // Main listener is on another port (e.g. 8045). Bind both 8765 and 8766 if available.
            let app_platform = app.clone().layer(axum::middleware::from_fn(target_platform_middleware));
            if let Ok(l) = tokio::net::TcpListener::bind(format!("127.0.0.1:{}", platform_target_port)).await {
                companion_port = Some(platform_target_port);
                tracing::info!("🔒 [Dual-Port Ingress] Platform proxy listening on http://127.0.0.1:{}", platform_target_port);
                tokio::spawn(async move {
                    let _ = axum::serve(l, app_platform).await;
                });
            }
            let app_ide = app.clone().layer(axum::middleware::from_fn(target_ide_middleware));
            if let Ok(l) = tokio::net::TcpListener::bind(format!("127.0.0.1:{}", ide_target_port)).await {
                tracing::info!("🔒 [Dual-Port Ingress] IDE proxy listening on http://127.0.0.1:{}", ide_target_port);
                tokio::spawn(async move {
                    let _ = axum::serve(l, app_ide).await;
                });
            }
        }

        // Layer the main app according to actual_port
        let app = if actual_port == ide_target_port {
            app.layer(axum::middleware::from_fn(target_ide_middleware))
        } else {
            app.layer(axum::middleware::from_fn(target_platform_middleware))
        };

        // 自动持久化 bridge_info.json 供 IDE 插件/外部客户端自动发现活动端口
        write_bridge_info(actual_port, companion_port);

        // 创建关闭通道
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();

        let server_instance = Self {
            shutdown_tx: Arc::new(tokio::sync::Mutex::new(Some(shutdown_tx))),
            custom_mapping: custom_mapping_state.clone(),
            proxy_state,
            upstream: state.upstream.clone(),
            security_state,
            zai_state,
            experimental: experimental_state.clone(),
            debug_logging: debug_logging_state.clone(),
            cloudflared_state,
            is_running: is_running_state,
            token_manager: token_manager.clone(),
            proxy_pool_state,
            proxy_pool_manager,
            only_raw_quota_models: only_raw_quota_models_state,
        };

        // 在新任务中启动service器
        let handle = tokio::spawn(async move {
            use hyper::server::conn::http1;
            use hyper_util::rt::TokioIo;
            use hyper_util::service::TowerToHyperService;

            loop {
                tokio::select! {
                    res = listener.accept() => {
                        match res {
                            Ok((stream, remote_addr)) => {
                                let io = TokioIo::new(stream);

                                // 注入 ConnectInfo (用于get真实 IP)
                                use tower::ServiceExt;
                                use hyper::body::Incoming;
                                let app_with_info = app.clone().map_request(move |mut req: axum::http::Request<Incoming>| {
                                    req.extensions_mut().insert(axum::extract::ConnectInfo(remote_addr));
                                    req
                                });

                                let service = TowerToHyperService::new(app_with_info);

                                tokio::task::spawn(async move {
                                    if let Err(err) = http1::Builder::new()
                                        .serve_connection(io, service)
                                        .with_upgrades() // 支持 WebSocket (如果以后需要)
                                        .await
                                    {
                                        debug!("连接handle结束或出错: {:?}", err);
                                    }
                                });
                            }
                            Err(e) => {
                                error!("接收连接failed: {:?}", e);
                            }
                        }
                    }
                    _ = &mut shutdown_rx => {
                        tracing::info!("反代service器停止监听");
                        break;
                    }
                }
            }
        });

        Ok((server_instance, handle))
    }

    /// 停止service器
    pub fn stop(&self) {
        let tx_mutex = self.shutdown_tx.clone();
        tokio::spawn(async move {
            let mut lock = tx_mutex.lock().await;
            if let Some(tx) = lock.take() {
                let _ = tx.send(());
                tracing::info!("Axum server 停止信号已发送");
            }
        });
    }
}

// ===== API handle器 (旧代码已移除，由 src/proxy/handlers/* 接管) =====

/// 健康checkhandle器
async fn health_check_handler() -> Response {
    Json(serde_json::json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION")
    }))
    .into_response()
}

/// 静默successhandle器 (用于拦截遥测日志等)
async fn silent_ok_handler() -> Response {
    StatusCode::OK.into_response()
}

// ============================================================================
// [PHASE 1] 整合后的 Admin Handlers
// ============================================================================

// [整合清理] 旧model定义与映射器已上移

async fn admin_list_accounts(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let accounts = state.account_service.list_accounts().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    let current_id = state.account_service.get_current_id().ok().flatten();

    let account_responses: Vec<AccountResponse> = accounts
        .into_iter()
        .map(|acc| {
            let is_current = current_id.as_ref().map(|id| id == &acc.id).unwrap_or(false);
            let quota = acc.quota.map(|q| QuotaResponse {
                models: q
                    .models
                    .into_iter()
                    .map(|m| ModelQuota {
                        name: m.name,
                        percentage: m.percentage,
                        reset_time: m.reset_time,
                    })
                    .collect(),
                last_updated: q.last_updated,
                subscription_tier: q.subscription_tier,
                is_forbidden: q.is_forbidden,
                quota_groups: q
                    .quota_groups
                    .map(|groups| groups.iter().map(quota_group_to_dto).collect()),
            });

            AccountResponse {
                id: acc.id,
                email: acc.email,
                name: acc.name,
                is_current,
                disabled: acc.disabled,
                disabled_reason: acc.disabled_reason,
                disabled_at: acc.disabled_at,
                proxy_disabled: acc.proxy_disabled,
                proxy_disabled_reason: acc.proxy_disabled_reason,
                proxy_disabled_at: acc.proxy_disabled_at,
                protected_models: acc.protected_models.into_iter().collect(),
                live_limited_models: acc.live_limited_models,
                validation_blocked: acc.validation_blocked,
                validation_blocked_until: acc.validation_blocked_until,
                validation_blocked_reason: acc.validation_blocked_reason,
                quota,
                device_bound: acc.device_profile.is_some(),
                last_used: acc.last_used,
            }
        })
        .collect();

    Ok(Json(AccountListResponse {
        current_account_id: current_id,
        accounts: account_responses,
    }))
}

/// Export accounts with refresh tokens (for backup/migration)
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportAccountsRequest {
    account_ids: Vec<String>,
}

async fn admin_export_accounts(
    State(_state): State<AppState>,
    Json(payload): Json<ExportAccountsRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let response = account::export_accounts_by_ids(&payload.account_ids).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    Ok(Json(response))
}

async fn admin_get_current_account(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let current_id = state.account_service.get_current_id().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    let response = if let Some(id) = current_id {
        let acc = account::load_account(&id).ok();
        acc.map(|acc| {
            let quota = acc.quota.map(|q| QuotaResponse {
                models: q
                    .models
                    .into_iter()
                    .map(|m| ModelQuota {
                        name: m.name,
                        percentage: m.percentage,
                        reset_time: m.reset_time,
                    })
                    .collect(),
                last_updated: q.last_updated,
                subscription_tier: q.subscription_tier,
                is_forbidden: q.is_forbidden,
                quota_groups: q
                    .quota_groups
                    .map(|groups| groups.iter().map(quota_group_to_dto).collect()),
            });

            AccountResponse {
                id: acc.id,
                email: acc.email,
                name: acc.name,
                is_current: true,
                disabled: acc.disabled,
                disabled_reason: acc.disabled_reason,
                disabled_at: acc.disabled_at,
                proxy_disabled: acc.proxy_disabled,
                proxy_disabled_reason: acc.proxy_disabled_reason,
                proxy_disabled_at: acc.proxy_disabled_at,
                protected_models: acc.protected_models.into_iter().collect(),
                live_limited_models: acc.live_limited_models,
                validation_blocked: acc.validation_blocked,
                validation_blocked_until: acc.validation_blocked_until,
                validation_blocked_reason: acc.validation_blocked_reason,
                quota,
                device_bound: acc.device_profile.is_some(),
                last_used: acc.last_used,
            }
        })
    } else {
        None
    };

    Ok(Json(response))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddAccountRequest {
    refresh_token: String,
}

async fn admin_add_account(
    State(state): State<AppState>,
    Json(payload): Json<AddAccountRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let account = state
        .account_service
        .add_account(&payload.refresh_token)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;

    // [FIX #1166] account变动后立即重新加载 TokenManager
    if let Err(e) = state.token_manager.load_accounts().await {
        logger::log_error(&format!(
            "[API] Failed to reload accounts after adding: {}",
            e
        ));
    }

    let current_id = state.account_service.get_current_id().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(to_account_response(&account, &current_id)))
}

fn is_safe_account_id(id: &str) -> bool {
    let trimmed = id.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 128
        && trimmed.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

async fn admin_delete_account(
    State(state): State<AppState>,
    Path(account_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    if !is_safe_account_id(&account_id) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse {
                error: "Invalid account ID format".to_string(),
            }),
        ));
    }

    state
        .account_service
        .delete_account(&account_id)
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;

    // [FIX #1166] account变动后立即重新加载 TokenManager
    if let Err(e) = state.token_manager.load_accounts().await {
        logger::log_error(&format!(
            "[API] Failed to reload accounts after deletion: {}",
            e
        ));
    }

    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct SwitchRequest {
    #[serde(default, alias = "accountId", alias = "account_id")]
    account_id: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default, alias = "target_ide", alias = "targetIde")]
    target_ide: Option<String>,
}

async fn admin_switch_account(
    State(state): State<AppState>,
    Json(payload): Json<SwitchRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    {
        let switching = state.switching.read().await;
        if *switching {
            return Err((
                StatusCode::CONFLICT,
                Json(ErrorResponse {
                    error: "Another switch operation is already in progress".to_string(),
                }),
            ));
        }
    }

    {
        let mut switching = state.switching.write().await;
        *switching = true;
    }

    let account_id = payload
        .account_id
        .or(payload.email)
        .unwrap_or_default();
    let target_ide = payload.target_ide.as_deref().or(Some("ide"));
    logger::log_info(&format!("[API] Starting account switch: {} (target_ide: {:?})", account_id, target_ide));

    let result = state
        .account_service
        .switch_account(&account_id, target_ide)
        .await;

    {
        let mut switching = state.switching.write().await;
        *switching = false;
    }

    match result {
        Ok(()) => {
            logger::log_info(&format!("[API] Account switch successful: {}", account_id));

            // [FIX #1166] account切换后立即同步内存status
            state.token_manager.clear_all_sessions();
            if let Err(e) = state.token_manager.load_accounts().await {
                logger::log_error(&format!(
                    "[API] Failed to reload accounts after switch: {}",
                    e
                ));
            }

            Ok(StatusCode::OK)
        }
        Err(e) => {
            logger::log_error(&format!("[API] Account switch failed: {}", e));
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            ))
        }
    }
}

async fn admin_refresh_all_quotas() -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)>
{
    logger::log_info("[API] Starting refresh of all account quotas");
    let stats = account::refresh_all_quotas_logic().await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    Ok(Json(stats))
}

async fn admin_refresh_account_by_id(
    State(state): State<AppState>,
    Path(account_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    logger::log_info(&format!("[API] Targeted quota refresh requested for account: {}", account_id));

    let resolved_id = if account_id.contains('@') {
        account::list_accounts()
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(ErrorResponse { error: e })))?
            .into_iter()
            .find(|a| a.email.eq_ignore_ascii_case(&account_id))
            .map(|a| a.id)
            .ok_or_else(|| {
                (
                    StatusCode::NOT_FOUND,
                    Json(ErrorResponse {
                        error: format!("Account with email {} not found", account_id),
                    }),
                )
            })?
    } else {
        account_id
    };

    let mut acc = account::load_account(&resolved_id).map_err(|e| {
        (
            StatusCode::NOT_FOUND,
            Json(ErrorResponse { error: e }),
        )
    })?;

    // Throttling Guard: Return cached quota if refreshed within last 15 seconds
    let now = chrono::Utc::now().timestamp();
    if let Some(existing_quota) = &acc.quota {
        if now.saturating_sub(existing_quota.last_updated) < 15 {
            return Ok(Json(serde_json::json!({
                "success": true,
                "account_id": resolved_id,
                "email": acc.email,
                "quota": existing_quota,
                "cached": true
            })));
        }
    }

    let quota = account::fetch_quota_with_retry(&mut acc).await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e.to_string() }),
        )
    })?;

    let _ = account::update_account_quota(&resolved_id, quota.clone());
    let _ = state.token_manager.reload_account(&resolved_id).await;

    Ok(Json(serde_json::json!({
        "success": true,
        "account_id": resolved_id,
        "email": acc.email,
        "quota": quota
    })))
}

// --- OAuth Handlers ---

async fn admin_prepare_oauth_url(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let url = state
        .account_service
        .prepare_oauth_url(None)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    Ok(Json(serde_json::json!({ "url": url })))
}

async fn admin_start_oauth_login(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let account = state
        .account_service
        .start_oauth_login(None)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    let current_id = state.account_service.get_current_id().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(to_account_response(&account, &current_id)))
}

async fn admin_complete_oauth_login(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let account = state
        .account_service
        .complete_oauth_login()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    let current_id = state.account_service.get_current_id().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    let account_clone = account.clone();
    tokio::spawn(async move {
        crate::modules::scheduler::trigger_warmup_for_account(&account_clone).await;
    });

    Ok(Json(to_account_response(&account, &current_id)))
}

async fn admin_cancel_oauth_login(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    state.account_service.cancel_oauth_login();
    Ok(StatusCode::OK)
}

#[derive(Deserialize)]
struct SubmitCodeRequest {
    code: String,
    state: Option<String>,
}

async fn admin_submit_oauth_code(
    State(state): State<AppState>,
    Json(payload): Json<SubmitCodeRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    state
        .account_service
        .submit_oauth_code(payload.code, payload.state)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    Ok(StatusCode::OK)
}

#[derive(Deserialize)]
struct SetOAuthClientRequest {
    #[serde(alias = "clientKey", alias = "oauthClientKey")]
    client_key: String,
}

async fn admin_list_oauth_clients() -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)>
{
    let clients = crate::modules::oauth::list_oauth_clients().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(serde_json::json!({ "clients": clients })))
}

async fn admin_get_active_oauth_client(
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let client_key = crate::modules::oauth::get_active_oauth_client_key().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(serde_json::json!({ "client_key": client_key })))
}

async fn admin_set_active_oauth_client(
    Json(payload): Json<SetOAuthClientRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::modules::oauth::set_active_oauth_client_key(&payload.client_key)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(ErrorResponse { error: e })))?;
    Ok(StatusCode::OK)
}

#[derive(Deserialize)]
struct BindDeviceRequest {
    #[serde(default = "default_bind_mode")]
    mode: String,
}

fn default_bind_mode() -> String {
    "generate".to_string()
}

async fn admin_bind_device(
    Path(account_id): Path<String>,
    Json(payload): Json<BindDeviceRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let result = account::bind_device_profile(&account_id, &payload.mode).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    Ok(Json(serde_json::json!({
        "success": true,
        "message": "Device fingerprint bound successfully",
        "device_profile": result,
    })))
}

#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)] // 预留日志接口结构体
struct LogsRequest {
    #[serde(default)]
    limit: usize,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    filter: String,
    #[serde(default)]
    errors_only: bool,
}

#[allow(dead_code)] // 预留日志接口
async fn admin_get_logs(
    Query(params): Query<LogsRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let limit = if params.limit == 0 { 50 } else { params.limit };
    let total =
        proxy_db::get_logs_count_filtered(&params.filter, params.errors_only).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    let logs =
        proxy_db::get_logs_filtered(&params.filter, params.errors_only, limit, params.offset)
            .map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ErrorResponse { error: e }),
                )
            })?;

    Ok(Json(serde_json::json!({
        "total": total,
        "logs": logs,
    })))
}

async fn admin_get_config() -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let cfg = config::load_app_config().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(cfg))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveConfigWrapper {
    config: AppConfig,
}

async fn admin_save_config(
    State(state): State<AppState>,
    Json(payload): Json<SaveConfigWrapper>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let new_config = payload.config;
    // 1. 持久化
    config::save_app_config(&new_config).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    // 2. 热update内存status
    // 这里我们直接复用内部组件的 update 方法
    // Note：AppState 本身持有各个组件的 Arc<RwLock> 或直接持有引用

    // 我们需要一个方式get到current的 AxumServer 实例来进行热update，
    // 或者直接操作 AppState 里的各status。
    // 在本重构中，各个status已经在 AppState 中了。

    // Update: model映射
    {
        let mut mapping = state.custom_mapping.write().await;
        *mapping = new_config.clone().proxy.custom_mapping;
    }

    // Update: 上游代理
    {
        let mut proxy = state.upstream_proxy.write().await;
        *proxy = new_config.clone().proxy.upstream_proxy;
    }

    // Update: 安全策略
    {
        let mut security = state.security.write().await;
        *security = crate::proxy::ProxySecurityConfig::from_proxy_config(&new_config.proxy);
    }

    // Update:  z.ai config
    {
        let mut zai = state.zai.write().await;
        *zai = new_config.clone().proxy.zai;
    }

    // Update: 实验性config
    {
        let mut exp = state.experimental.write().await;
        *exp = new_config.clone().proxy.experimental;
    }

    // Update: 代理池config（Web/Docker saveconfig时热update）
    {
        let mut pool = state.proxy_pool_state.write().await;
        *pool = new_config.clone().proxy.proxy_pool;
    }

    Ok(StatusCode::OK)
}

// [FIX Web Mode] Get proxy pool config
async fn admin_get_proxy_pool_config(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let config = state.proxy_pool_state.read().await;
    Ok(Json(config.clone()))
}

// [FIX Web Mode] Get all account proxy bindings
async fn admin_get_all_account_bindings(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let bindings = state.proxy_pool_manager.get_all_bindings_snapshot();
    Ok(Json(bindings))
}

// [FIX Web Mode] Bind account to proxy
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BindAccountProxyRequest {
    account_id: String,
    proxy_id: String,
}

async fn admin_bind_account_proxy(
    State(state): State<AppState>,
    Json(payload): Json<BindAccountProxyRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    state
        .proxy_pool_manager
        .bind_account_to_proxy(payload.account_id, payload.proxy_id)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    Ok(StatusCode::OK)
}

// [FIX Web Mode] Unbind account from proxy
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UnbindAccountProxyRequest {
    account_id: String,
}

async fn admin_unbind_account_proxy(
    State(state): State<AppState>,
    Json(payload): Json<UnbindAccountProxyRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    state
        .proxy_pool_manager
        .unbind_account_proxy(payload.account_id)
        .await;
    Ok(StatusCode::OK)
}

// [FIX Web Mode] Get account proxy binding
async fn admin_get_account_proxy_binding(
    State(state): State<AppState>,
    Path(account_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let binding = state.proxy_pool_manager.get_account_binding(&account_id);
    Ok(Json(binding))
}

// [FIX Web Mode] Trigger proxy pool health check
async fn admin_trigger_proxy_health_check(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    state.proxy_pool_manager.health_check().await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    // Return: update后的代理池config（包含健康status）
    let config = state.proxy_pool_state.read().await;
    Ok(Json(serde_json::json!({
        "success": true,
        "message": "Health check completed",
        "proxies": config.proxies,
    })))
}

async fn admin_get_proxy_status(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    // 在 Headless/Axum 模式下，AxumServer 既然在运行，通常就是 running
    let active_accounts = state.token_manager.len();

    let is_running = { *state.is_running.read().await };
    Ok(Json(serde_json::json!({
        "running": is_running,
        "port": state.port,
        "base_url": format!("http://127.0.0.1:{}", state.port),
        "active_accounts": active_accounts,
    })))
}

async fn admin_start_proxy_service(State(state): State<AppState>) -> impl IntoResponse {
    // 1. 持久化config (修复 #1166)
    if let Ok(mut config) = crate::modules::config::load_app_config() {
        config.proxy.auto_start = true;
        let _ = crate::modules::config::save_app_config(&config);
    }

    // 2. 确保account已加载 (if is第一次启动)
    if let Err(e) = state.token_manager.load_accounts().await {
        logger::log_error(&format!("[API] enabledservice并加载accountfailed: {}", e));
    }

    let mut running = state.is_running.write().await;
    *running = true;
    logger::log_info("[API] 反代service功能已enabled (持久化已同步)");
    StatusCode::OK
}

async fn admin_stop_proxy_service(State(state): State<AppState>) -> impl IntoResponse {
    // 1. 持久化config (修复 #1166)
    if let Ok(mut config) = crate::modules::config::load_app_config() {
        config.proxy.auto_start = false;
        let _ = crate::modules::config::save_app_config(&config);
    }

    let mut running = state.is_running.write().await;
    *running = false;
    logger::log_info("[API] 反代service功能已disabled (Axum 模式 / 持久化已同步)");
    StatusCode::OK
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateMappingWrapper {
    config: crate::proxy::config::ProxyConfig,
}

async fn admin_update_model_mapping(
    State(state): State<AppState>,
    Json(payload): Json<UpdateMappingWrapper>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let config = payload.config;

    // 1. update内存status (热update)
    {
        let mut mapping = state.custom_mapping.write().await;
        *mapping = config.custom_mapping.clone();
    }

    // 2. 持久化到硬盘 (修复 #1149)
    // 加载currentconfig，update mapping，然后save
    let mut app_config = crate::modules::config::load_app_config().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    app_config.proxy.custom_mapping = config.custom_mapping;

    crate::modules::config::save_app_config(&app_config).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    logger::log_info("[API] model映射已通过 API 热update并save");
    Ok(StatusCode::OK)
}

async fn admin_generate_api_key() -> impl IntoResponse {
    let new_key = format!("sk-{}", uuid::Uuid::new_v4().to_string().replace("-", ""));
    Json(new_key)
}

async fn admin_clear_proxy_session_bindings(State(state): State<AppState>) -> impl IntoResponse {
    state.token_manager.clear_all_sessions();
    logger::log_info("[API] 已清除所有会话绑定");
    StatusCode::OK
}

async fn admin_clear_all_rate_limits(State(state): State<AppState>) -> impl IntoResponse {
    state.token_manager.clear_all_rate_limits();
    logger::log_info("[API] 已清除所有限流记录");
    StatusCode::OK
}

async fn admin_clear_rate_limit(
    State(state): State<AppState>,
    Path(account_id): Path<String>,
) -> impl IntoResponse {
    let cleared = state.token_manager.clear_rate_limit(&account_id);
    if cleared {
        logger::log_info(&format!("[API] 已清除account {} 的限流记录", account_id));
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    }
}

async fn admin_get_preferred_account(State(state): State<AppState>) -> impl IntoResponse {
    let pref = state.token_manager.get_preferred_account().await;
    Json(pref)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetPreferredAccountRequest {
    account_id: Option<String>,
}

async fn admin_set_preferred_account(
    State(state): State<AppState>,
    Json(payload): Json<SetPreferredAccountRequest>,
) -> impl IntoResponse {
    state
        .token_manager
        .set_preferred_account(payload.account_id)
        .await;
    StatusCode::OK
}

async fn admin_fetch_zai_models(
    Path(_id): Path<String>,
    Json(payload): Json<serde_json::Value>, // 复用前端传来的参数
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    // 这里简单实现，如果需要更复杂的抓取逻辑，可以调用 zai 模块
    // 目前前端 fetch_zai_models 本质上也是一个Utility functions，
    // 我们可以在后端通过 reqwest 代理抓取。
    let zai_config = payload.get("zai").ok_or_else(|| {
        (
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse {
                error: "Missing zai config".to_string(),
            }),
        )
    })?;

    let api_key = zai_config
        .get("api_key")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let base_url = zai_config
        .get("base_url")
        .and_then(|v| v.as_str())
        .unwrap_or("https://api.z.ai");

    // 尝试从 z.ai getmodel
    let client = reqwest::Client::new();
    let resp = client
        .get(format!("{}/v1/models", base_url))
        .header("Authorization", format!("Bearer {}", api_key))
        .send()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    error: e.to_string(),
                }),
            )
        })?;

    let data: serde_json::Value = resp.json().await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )
    })?;

    // 提取model ID 列表
    let models = data
        .get("data")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|m| {
                    m.get("id")
                        .and_then(|id| id.as_str().map(|s| s.to_string()))
                })
                .collect::<Vec<String>>()
        })
        .unwrap_or_default();

    Ok(Json(models))
}

async fn admin_set_proxy_monitor_enabled(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
    let enabled = payload
        .get("enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // [FIX #1269] 只有在status真正改变时才记录日志并set，避免重复触发导致的"重启"错觉
    if state.monitor.is_enabled() != enabled {
        state.monitor.set_enabled(enabled);
        logger::log_info(&format!("[API] 监控status已set为: {}", enabled));
    }

    StatusCode::OK
}

async fn admin_get_proxy_logs_count_filtered(
    Query(params): Query<LogsRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let res = tokio::task::spawn_blocking(move || {
        proxy_db::get_logs_count_filtered(&params.filter, params.errors_only)
    })
    .await;

    match res {
        Ok(Ok(count)) => Ok(Json(count)),
        Ok(Err(e)) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )),
    }
}

async fn admin_clear_proxy_logs() -> impl IntoResponse {
    let _ = tokio::task::spawn_blocking(|| {
        if let Err(e) = proxy_db::clear_logs() {
            logger::log_error(&format!("[API] 清除反代日志failed: {}", e));
        }
    })
    .await;
    logger::log_info("[API] 已清除所有反代日志");
    StatusCode::OK
}

async fn admin_get_proxy_log_detail(
    Path(log_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let res =
        tokio::task::spawn_blocking(move || crate::modules::proxy_db::get_log_detail(&log_id))
            .await;

    match res {
        Ok(Ok(log)) => Ok(Json(log)),
        Ok(Err(e)) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )),
    }
}

#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
struct LogsFilterQuery {
    #[serde(default)]
    filter: String,
    #[serde(default)]
    errors_only: bool,
    #[serde(default)]
    limit: usize,
    #[serde(default)]
    offset: usize,
}

async fn admin_get_proxy_logs_filtered(
    Query(params): Query<LogsFilterQuery>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let res = tokio::task::spawn_blocking(move || {
        crate::modules::proxy_db::get_logs_filtered(
            &params.filter,
            params.errors_only,
            params.limit,
            params.offset,
        )
    })
    .await;

    match res {
        Ok(Ok(logs)) => Ok(Json(logs)),
        Ok(Err(e)) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )),
    }
}

async fn admin_get_proxy_stats(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let stats = state.monitor.get_stats().await;
    Ok(Json(stats))
}

async fn admin_get_data_dir_path() -> impl IntoResponse {
    match crate::modules::account::get_data_dir() {
        Ok(p) => Json(p.to_string_lossy().to_string()),
        Err(e) => Json(format!("Error: {}", e)),
    }
}

// --- User Token Handlers ---

async fn admin_list_user_tokens() -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let tokens = crate::commands::user_token::list_user_tokens()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    Ok(Json(tokens))
}

async fn admin_get_user_token_summary(
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let summary = crate::commands::user_token::get_user_token_summary()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    Ok(Json(summary))
}

async fn admin_create_user_token(
    Json(payload): Json<crate::commands::user_token::CreateTokenRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let token = crate::commands::user_token::create_user_token(payload)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    Ok(Json(token))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenewTokenRequest {
    expires_type: String,
}

async fn admin_renew_user_token(
    Path(id): Path<String>,
    Json(payload): Json<RenewTokenRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::commands::user_token::renew_user_token(id, payload.expires_type)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    Ok(StatusCode::OK)
}

async fn admin_delete_user_token(
    Path(id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::commands::user_token::delete_user_token(id)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    Ok(StatusCode::NO_CONTENT)
}

async fn admin_update_user_token(
    Path(id): Path<String>,
    Json(payload): Json<crate::commands::user_token::UpdateTokenRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::commands::user_token::update_user_token(id, payload)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    Ok(StatusCode::OK)
}

async fn admin_should_check_updates() -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)>
{
    let settings = crate::modules::update_checker::load_update_settings().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    let should = crate::modules::update_checker::should_check_for_updates(&settings);
    Ok(Json(should))
}

async fn admin_get_antigravity_path() -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)>
{
    let path = crate::commands::get_antigravity_path(Some(true))
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    Ok(Json(path))
}

async fn admin_get_antigravity_args() -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)>
{
    let args = crate::commands::get_antigravity_args().await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(args))
}

async fn admin_clear_antigravity_cache(
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let res = crate::commands::clear_antigravity_cache()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    Ok(Json(res))
}

async fn admin_get_antigravity_cache_paths(
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let res = crate::commands::get_antigravity_cache_paths()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    Ok(Json(res))
}

async fn admin_clear_log_cache() -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::commands::clear_log_cache().await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(StatusCode::OK)
}

// Token Stats Handlers
#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
struct StatsPeriodQuery {
    hours: Option<i64>,
    days: Option<i64>,
    weeks: Option<i64>,
}

async fn admin_get_token_stats_hourly(
    Query(p): Query<StatsPeriodQuery>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let hours = p.hours.unwrap_or(24);
    let res = tokio::task::spawn_blocking(move || token_stats::get_hourly_stats(hours)).await;

    match res {
        Ok(Ok(stats)) => Ok(Json(stats)),
        Ok(Err(e)) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )),
    }
}

async fn admin_get_token_stats_daily(
    Query(p): Query<StatsPeriodQuery>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let days = p.days.unwrap_or(7);
    let res = tokio::task::spawn_blocking(move || token_stats::get_daily_stats(days)).await;

    match res {
        Ok(Ok(stats)) => Ok(Json(stats)),
        Ok(Err(e)) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )),
    }
}

async fn admin_get_token_stats_weekly(
    Query(p): Query<StatsPeriodQuery>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let weeks = p.weeks.unwrap_or(4);
    let res = tokio::task::spawn_blocking(move || token_stats::get_weekly_stats(weeks)).await;

    match res {
        Ok(Ok(stats)) => Ok(Json(stats)),
        Ok(Err(e)) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )),
    }
}

async fn admin_get_token_stats_by_account(
    Query(p): Query<StatsPeriodQuery>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let hours = p.hours.unwrap_or(168);
    let res = tokio::task::spawn_blocking(move || token_stats::get_account_stats(hours)).await;

    match res {
        Ok(Ok(stats)) => Ok(Json(stats)),
        Ok(Err(e)) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )),
    }
}

async fn admin_get_token_stats_summary(
    Query(p): Query<StatsPeriodQuery>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let hours = p.hours.unwrap_or(168);
    let res = tokio::task::spawn_blocking(move || token_stats::get_summary_stats(hours)).await;

    match res {
        Ok(Ok(stats)) => Ok(Json(stats)),
        Ok(Err(e)) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )),
    }
}

async fn admin_get_token_stats_by_model(
    Query(p): Query<StatsPeriodQuery>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let hours = p.hours.unwrap_or(168);
    let res = tokio::task::spawn_blocking(move || token_stats::get_model_stats(hours)).await;

    match res {
        Ok(Ok(stats)) => Ok(Json(stats)),
        Ok(Err(e)) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )),
    }
}

async fn admin_get_token_stats_model_trend_hourly(
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let res = tokio::task::spawn_blocking(|| {
        token_stats::get_model_trend_hourly(24) // Default 24 hours
    })
    .await;

    match res {
        Ok(Ok(stats)) => Ok(Json(stats)),
        Ok(Err(e)) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )),
    }
}

async fn admin_get_token_stats_model_trend_daily(
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let res = tokio::task::spawn_blocking(|| {
        token_stats::get_model_trend_daily(7) // Default 7 days
    })
    .await;

    match res {
        Ok(Ok(stats)) => Ok(Json(stats)),
        Ok(Err(e)) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )),
    }
}

async fn admin_get_token_stats_account_trend_hourly(
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let res = tokio::task::spawn_blocking(|| {
        token_stats::get_account_trend_hourly(24) // Default 24 hours
    })
    .await;

    match res {
        Ok(Ok(stats)) => Ok(Json(stats)),
        Ok(Err(e)) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )),
    }
}

async fn admin_get_token_stats_account_trend_daily(
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let res = tokio::task::spawn_blocking(|| {
        token_stats::get_account_trend_daily(7) // Default 7 days
    })
    .await;

    match res {
        Ok(Ok(stats)) => Ok(Json(stats)),
        Ok(Err(e)) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )),
    }
}

async fn admin_clear_token_stats() -> impl IntoResponse {
    let res = tokio::task::spawn_blocking(|| {
        // Clear databases (brute force)
        if let Ok(path) = token_stats::get_db_path() {
            let _ = std::fs::remove_file(path);
        }
        let _ = token_stats::init_db();
    })
    .await;

    match res {
        Ok(_) => {
            logger::log_info("[API] 已清除所有 Token 统计data");
            StatusCode::OK
        }
        Err(e) => {
            logger::log_error(&format!("[API] 清除 Token 统计datafailed: {}", e));
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}

async fn admin_get_update_settings() -> impl IntoResponse {
    // 從真實模組加載設置
    match crate::modules::update_checker::load_update_settings() {
        Ok(s) => Json(serde_json::to_value(s).unwrap_or_default()),
        Err(_) => Json(serde_json::json!({
            "auto_check": true,
            "last_check_time": 0,
            "check_interval_hours": 24
        })),
    }
}

async fn admin_check_for_updates() -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let info = crate::modules::update_checker::check_for_updates()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    Ok(Json(info))
}

async fn admin_update_last_check_time(
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::modules::update_checker::update_last_check_time().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(StatusCode::OK)
}

async fn admin_save_update_settings(Json(settings): Json<serde_json::Value>) -> impl IntoResponse {
    if let Ok(s) =
        serde_json::from_value::<crate::modules::update_checker::UpdateSettings>(settings)
    {
        let _ = crate::modules::update_checker::save_update_settings(&s);
        StatusCode::OK
    } else {
        StatusCode::BAD_REQUEST
    }
}

async fn admin_is_auto_launch_enabled() -> impl IntoResponse {
    // Note: Autostart requires tauri::AppHandle, which is not available in Axum State easily.
    // For now, return false in Web mode.
    Json(false)
}

async fn admin_toggle_auto_launch(Json(_payload): Json<serde_json::Value>) -> impl IntoResponse {
    // Note: Autostart requires tauri::AppHandle.
    StatusCode::NOT_IMPLEMENTED
}

async fn admin_get_http_api_settings() -> impl IntoResponse {
    Json(serde_json::json!({ "enabled": true, "port": 8045 }))
}

// [整合清理] 冗餘導入已移除

#[derive(Deserialize)]
struct BulkDeleteRequest {
    #[serde(rename = "accountIds")]
    account_ids: Vec<String>,
}

async fn admin_delete_accounts(
    Json(payload): Json<BulkDeleteRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::modules::account::delete_accounts(&payload.account_ids).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(StatusCode::OK)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReorderRequest {
    account_ids: Vec<String>,
}

async fn admin_reorder_accounts(
    State(state): State<AppState>,
    Json(payload): Json<ReorderRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::modules::account::reorder_accounts(&payload.account_ids).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    // [FIX #1166] 排序变动后立即重新加载 TokenManager
    if let Err(e) = state.token_manager.load_accounts().await {
        logger::log_error(&format!(
            "[API] Failed to reload accounts after reorder: {}",
            e
        ));
    }

    Ok(StatusCode::OK)
}

async fn admin_fetch_account_quota(
    Path(account_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let mut account = crate::modules::load_account(&account_id).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    let quota = crate::modules::account::fetch_quota_with_retry(&mut account)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    error: e.to_string(),
                }),
            )
        })?;

    crate::modules::update_account_quota(&account_id, quota.clone()).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    Ok(Json(quota))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToggleProxyRequest {
    enable: bool,
    reason: Option<String>,
}

async fn admin_toggle_proxy_status(
    State(state): State<AppState>,
    Path(account_id): Path<String>,
    Json(payload): Json<ToggleProxyRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    if !is_safe_account_id(&account_id) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse {
                error: "Invalid account ID format".to_string(),
            }),
        ));
    }

    crate::modules::account::toggle_proxy_status(
        &account_id,
        payload.enable,
        payload.reason.as_deref(),
    )
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    // Synchronize到运行中的反代service
    let _ = state.token_manager.reload_account(&account_id).await;

    Ok(StatusCode::OK)
}

async fn admin_warm_up_all_accounts() -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)>
{
    let result = crate::commands::warm_up_all_accounts().await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(result))
}

async fn admin_warm_up_account(
    Path(account_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let result = crate::commands::warm_up_account(account_id)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    Ok(Json(result))
}

async fn admin_save_http_api_settings(
    Json(payload): Json<crate::modules::http_api::HttpApiSettings>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::modules::http_api::save_settings(&payload).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(StatusCode::OK)
}

// Antigravity Toolkit & IDE Integration Handlers
async fn admin_toolkit_heartbeat(
    Json(payload): Json<crate::modules::ide_scanner::ToolkitHeartbeatPayload>,
) -> impl IntoResponse {
    let active_email = payload.active_email.clone();
    let target_env = if payload.ide.to_lowercase().contains("platform") {
        "platform"
    } else {
        "ide"
    };
    crate::modules::ide_scanner::record_heartbeat(payload);

    // Synchronize active account based on target reported in heartbeat (Platform or IDE)
    if let Some(ref email) = active_email {
        if !email.trim().is_empty() {
            if let Ok(Some(acc)) = crate::modules::account::find_account_by_email(email) {
                if let Ok(targets) = crate::modules::account::get_active_target_accounts() {
                    let is_already_active = if target_env == "platform" {
                        targets.platform.as_deref() == Some(&acc.id)
                    } else {
                        targets.ide.as_deref() == Some(&acc.id)
                    };
                    if !is_already_active {
                        let _ = crate::modules::account::set_current_account_id_with_target(&acc.id, Some(target_env));
                        logger::log_info(&format!(
                            "[Toolkit Heartbeat] Synchronized active {} target to account {} ({})",
                            target_env, acc.email, acc.id
                        ));
                    }
                }
            }
        }
    }

    let pending_command = crate::modules::ide_scanner::pop_command();
    Json(serde_json::json!({
        "status": "ok",
        "command": pending_command,
    }))
}

#[derive(Deserialize)]
struct PollCommandQuery {
    timeout: Option<u64>,
    ide: Option<String>,
    email: Option<String>,
}

async fn admin_toolkit_poll_commands(
    Query(query): Query<PollCommandQuery>,
) -> impl IntoResponse {
    // Proactively touch heartbeat on every poll to guarantee Shield recognizes active IDE tunnel
    crate::modules::ide_scanner::touch_heartbeat(
        query.ide.as_deref().or(Some("Antigravity IDE")),
        query.email.as_deref(),
    );

    let timeout = query.timeout.unwrap_or(20);
    let cmd = crate::modules::ide_scanner::wait_for_command(timeout).await;
    if let Some(c) = cmd {
        Json(serde_json::json!({ "status": "ok", "command": c }))
    } else {
        Json(serde_json::json!({ "status": "timeout", "command": null }))
    }
}

async fn admin_toolkit_status() -> impl IntoResponse {
    Json(crate::modules::ide_scanner::get_connection_status())
}

async fn admin_detect_installed_ides() -> impl IntoResponse {
    Json(crate::modules::ide_scanner::detect_all_ides())
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AdminArgonOverrideDto {
    pub enabled: bool,
    pub tier: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_model: Option<String>,
}

async fn admin_toolkit_get_argon_override() -> impl IntoResponse {
    let cfg = crate::proxy::config::get_argon_override_config();
    let target = match cfg.tier.to_lowercase().as_str() {
        "low" => "gemini-4-argon-low",
        "medium" => "gemini-4-argon-medium",
        _ => "gemini-4-argon-high",
    };
    Json(AdminArgonOverrideDto {
        enabled: cfg.enabled,
        tier: cfg.tier,
        target_model: Some(target.to_string()),
    })
}

async fn admin_toolkit_set_argon_override(
    Json(payload): Json<AdminArgonOverrideDto>,
) -> impl IntoResponse {
    let tier = match payload.tier.to_lowercase().as_str() {
        "low" => "low".to_string(),
        "medium" => "medium".to_string(),
        _ => "high".to_string(),
    };
    let new_cfg = crate::proxy::config::IdeArgonOverrideConfig {
        enabled: payload.enabled,
        tier: tier.clone(),
    };
    crate::proxy::config::update_argon_override_config(new_cfg.clone());

    if let Ok(mut app_cfg) = crate::modules::config::load_app_config() {
        app_cfg.proxy.ide_argon_override = new_cfg;
        let _ = crate::modules::config::save_app_config(&app_cfg);
    }

    let target = match tier.as_str() {
        "low" => "gemini-4-argon-low",
        "medium" => "gemini-4-argon-medium",
        _ => "gemini-4-argon-high",
    };

    Json(serde_json::json!({
        "status": "ok",
        "enabled": payload.enabled,
        "tier": tier,
        "target_model": target
    }))
}

#[derive(Deserialize)]
struct WatchtowerQuery {
    hours: Option<u64>,
    source: Option<String>,
    include_active: Option<bool>,
}

async fn admin_toolkit_watchtower(
    Query(query): Query<WatchtowerQuery>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let report = tokio::task::spawn_blocking(move || {
        crate::modules::session_watchdog::scan_session_watchtower(
            query.hours,
            query.source,
            query.include_active,
        )
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )
    })?
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    Ok(Json(report))
}

#[derive(Deserialize)]
struct AdminToolkitSyncActiveRequest {
    #[serde(alias = "accountId", alias = "account_id")]
    account_id: Option<String>,
    email: Option<String>,
    target_ide: Option<String>,
}

async fn admin_toolkit_sync_active(
    State(state): State<AppState>,
    Json(payload): Json<AdminToolkitSyncActiveRequest>,
) -> impl IntoResponse {
    use tauri::Emitter;

    // Touch heartbeat on active account sync from toolkit
    crate::modules::ide_scanner::touch_heartbeat(
        payload.target_ide.as_deref().or(Some("Antigravity IDE")),
        payload.email.as_deref(),
    );

    let account_id = payload.account_id.or(payload.email).unwrap_or_default();
    let target_ide = payload.target_ide.as_deref().or(Some("ide"));

    logger::log_info(&format!(
        "[Toolkit API] Sync active account notification: {} (target_ide: {:?})",
        account_id, target_ide
    ));

    // Resolve UUID if email was provided
    let resolved_id = {
        if let Ok(index) = crate::modules::account::load_account_index() {
            index
                .accounts
                .iter()
                .find(|s| s.id == account_id || s.email.eq_ignore_ascii_case(&account_id))
                .map(|s| s.id.clone())
                .unwrap_or_else(|| account_id.clone())
        } else {
            account_id.clone()
        }
    };

    let _ = crate::modules::account::set_current_account_id_with_target(&resolved_id, target_ide);

    // Synchronize target-isolated system keyring and device profile
    if let Ok(account) = crate::modules::account::load_account(&resolved_id) {
        if let Err(e) = crate::modules::integration::write_to_system_keyring_for_target(&account, target_ide) {
            logger::log_warn(&format!(
                "[Toolkit API] Warning: Failed to sync system keyring on switch (target {:?}): {}",
                target_ide, e
            ));
        }
        if target_ide == Some("ide") {
            crate::modules::integration::refresh_ide_daemons_for_target(Some("ide"));
        }
        if let Ok(storage_path) = crate::modules::device::get_storage_path(target_ide) {
            if let Some(ref profile) = account.device_profile {
                let _ = crate::modules::device::write_profile(&storage_path, profile);
            }
        }
    }

    // Reload token manager in memory
    state.token_manager.clear_all_sessions();
    let _ = state.token_manager.load_accounts().await;

    // Emit event to Desktop UI so Shield immediately refreshes without window reload
    if let crate::modules::integration::SystemManager::Desktop(ref handle) = state.integration {
        let _ = handle.emit("tray://account-switched", resolved_id.clone());
        let _ = handle.emit("accounts://refreshed", ());
        crate::modules::tray::update_tray_menus(handle);
    }

    Json(serde_json::json!({
        "status": "ok",
        "account_id": resolved_id,
        "message": "Shield UI active account synchronized in-memory"
    }))
}

pub fn write_bridge_info(primary_port: u16, companion_port: Option<u16>) {
    if let Some(home) = dirs::home_dir() {
        let shield_dir = home.join(".antigravity_shield");
        let _ = std::fs::create_dir_all(&shield_dir);
        let info_path = shield_dir.join("bridge_info.json");
        let json = serde_json::json!({
            "pid": std::process::id(),
            "port": primary_port,
            "companion_port": companion_port,
            "api_url": format!("http://127.0.0.1:{}", primary_port),
            "heartbeat_url": format!("http://127.0.0.1:{}/api/toolkit/heartbeat", primary_port),
            "status": "running",
            "timestamp": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        });
        if let Ok(content) = serde_json::to_string_pretty(&json) {
            let _ = std::fs::write(&info_path, content);
            tracing::info!("[Toolkit Bridge] Discovery metadata written to {}", info_path.display());
        }
    }
}

/// Nudges bridge_info.json timestamp so IDE extensions immediately wake up and send heartbeat
pub fn touch_bridge_info() {
    if let Some(home) = dirs::home_dir() {
        let info_path = home.join(".antigravity_shield").join("bridge_info.json");
        if info_path.exists() {
            if let Ok(content) = std::fs::read_to_string(&info_path) {
                if let Ok(mut json) = serde_json::from_str::<serde_json::Value>(&content) {
                    if let Some(obj) = json.as_object_mut() {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        obj.insert("timestamp".to_string(), serde_json::json!(now));
                        if let Ok(updated) = serde_json::to_string_pretty(&json) {
                            let _ = std::fs::write(&info_path, updated);
                        }
                    }
                }
            }
        }
    }
}

#[derive(Deserialize)]
struct AdminInstallToolkitRequest {
    ide_id: String,
}

async fn admin_install_toolkit_to_ide(
    Json(payload): Json<AdminInstallToolkitRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    tokio::task::spawn_blocking(move || crate::modules::ide_scanner::install_toolkit_to_ide(&payload.ide_id))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e.to_string() }))))?
        .map(|msg| Json(serde_json::json!({ "success": true, "message": msg })))
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))))
}

// Cloudflared Handlers
async fn admin_cloudflared_get_status(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    state
        .cloudflared_state
        .ensure_manager()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;

    let lock = state.cloudflared_state.manager.read().await;
    if let Some(manager) = lock.as_ref() {
        let (installed, version) = manager.check_installed().await;
        let mut status = manager.get_status().await;
        status.installed = installed;
        status.version = version;
        if !installed {
            status.running = false;
            status.url = None;
        }
        Ok(Json(status))
    } else {
        Ok(Json(
            crate::modules::cloudflared::CloudflaredStatus::default(),
        ))
    }
}

async fn admin_cloudflared_install(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    state
        .cloudflared_state
        .ensure_manager()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;

    let lock = state.cloudflared_state.manager.read().await;
    if let Some(manager) = lock.as_ref() {
        let status = manager.install().await.map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
        Ok(Json(status))
    } else {
        Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: "Manager not initialized".to_string(),
            }),
        ))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CloudflaredStartRequest {
    config: crate::modules::cloudflared::CloudflaredConfig,
}

async fn admin_cloudflared_start(
    State(state): State<AppState>,
    Json(payload): Json<CloudflaredStartRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    state
        .cloudflared_state
        .ensure_manager()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;

    let lock = state.cloudflared_state.manager.read().await;
    if let Some(manager) = lock.as_ref() {
        let status = manager.start(payload.config).await.map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
        Ok(Json(status))
    } else {
        Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: "Manager not initialized".to_string(),
            }),
        ))
    }
}

async fn admin_cloudflared_stop(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    state
        .cloudflared_state
        .ensure_manager()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;

    let lock = state.cloudflared_state.manager.read().await;
    if let Some(manager) = lock.as_ref() {
        let status = manager.stop().await.map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
        Ok(Json(status))
    } else {
        Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: "Manager not initialized".to_string(),
            }),
        ))
    }
}

// --- Supplementary Account Handlers ---

async fn admin_get_device_profiles(
    State(_state): State<AppState>,
    Path(account_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let profiles = account::get_device_profiles(&account_id).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(profiles))
}

async fn admin_list_device_versions(
    State(_state): State<AppState>,
    Path(account_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let profiles = account::get_device_profiles(&account_id).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(profiles))
}

async fn admin_preview_generate_profile(
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let profile = crate::modules::device::generate_profile();
    Ok(Json(profile))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BindDeviceProfileWrapper {
    #[serde(default)]
    account_id: String,
    #[serde(alias = "profile")]
    profile_wrapper: DeviceProfileApiWrapper,
}

// 用于 API 的 DeviceProfile 包装器，支持 camelCase 输入
#[derive(Deserialize)]
struct DeviceProfileApiWrapper {
    #[serde(alias = "machineId")]
    machine_id: String,
    #[serde(alias = "macMachineId")]
    mac_machine_id: String,
    #[serde(alias = "devDeviceId")]
    dev_device_id: String,
    #[serde(alias = "sqmId")]
    sqm_id: String,
}

impl From<DeviceProfileApiWrapper> for crate::models::account::DeviceProfile {
    fn from(wrapper: DeviceProfileApiWrapper) -> Self {
        Self {
            machine_id: wrapper.machine_id,
            mac_machine_id: wrapper.mac_machine_id,
            dev_device_id: wrapper.dev_device_id,
            sqm_id: wrapper.sqm_id,
        }
    }
}

async fn admin_bind_device_profile_with_profile(
    State(_state): State<AppState>,
    Path(account_id): Path<String>,
    Json(payload): Json<BindDeviceProfileWrapper>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    // 优先使用 payload 中的 account_id（前端发送的），如果没有则使用路径参数
    let target_account_id = if !payload.account_id.is_empty() {
        &payload.account_id
    } else {
        &account_id
    };

    let profile: crate::models::account::DeviceProfile = payload.profile_wrapper.into();

    let result = account::bind_device_profile_with_profile(target_account_id, profile, None)
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    Ok(Json(result))
}

async fn admin_restore_original_device(
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let msg = account::restore_original_device().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(msg))
}

async fn admin_restore_device_version(
    State(_state): State<AppState>,
    Path((account_id, version_id)): Path<(String, String)>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let profile = account::restore_device_version(&account_id, &version_id).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(profile))
}

async fn admin_delete_device_version(
    State(_state): State<AppState>,
    Path((account_id, version_id)): Path<(String, String)>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    account::delete_device_version(&account_id, &version_id).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(StatusCode::NO_CONTENT)
}

async fn admin_open_folder() -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    // Note: In Web mode, this may not actually open a local folder unless the backend handles it.
    // For ABV_Refactor, the backend should use opener to open it on the server (the desktop).
    crate::commands::open_data_folder().await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(StatusCode::OK)
}

// --- Import Handlers ---

#[derive(Deserialize)]
struct BulkImportAccountItem {
    email: String,
    refresh_token: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum BulkImportRequestPayload {
    List(Vec<BulkImportAccountItem>),
    Wrapped { accounts: Vec<BulkImportAccountItem> },
}

async fn admin_import_bulk_accounts(
    State(state): State<AppState>,
    Json(payload): Json<BulkImportRequestPayload>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let items = match payload {
        BulkImportRequestPayload::List(v) => v,
        BulkImportRequestPayload::Wrapped { accounts } => accounts,
    };
    let mut imported = 0usize;
    let mut skipped = 0usize;
    let mut errors = Vec::new();

    for item in items {
        let email = item.email.trim().to_string();
        let refresh_token = item.refresh_token.trim().to_string();
        if email.is_empty() || refresh_token.is_empty() {
            skipped += 1;
            continue;
        }
        let token = crate::models::TokenData::new(
            item.access_token.unwrap_or_default(),
            refresh_token,
            0,
            Some(email.clone()),
            item.project_id,
            None,
            false,
            None,
        );
        match crate::modules::account::upsert_account(email.clone(), item.name, token) {
            Ok(_) => imported += 1,
            Err(e) => {
                skipped += 1;
                errors.push(format!("{}: {}", email, e));
            }
        }
    }

    let _ = state.token_manager.load_accounts().await;
    Ok(Json(serde_json::json!({
        "success": true,
        "imported": imported,
        "skipped": skipped,
        "errors": errors,
    })))
}

async fn admin_import_v1_accounts(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let accounts = migration::import_from_v1().await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    // [FIX #1166] 导入后立即加载
    let _ = state.token_manager.load_accounts().await;

    let current_id = state.account_service.get_current_id().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    let responses: Vec<AccountResponse> = accounts
        .iter()
        .map(|a| to_account_response(a, &current_id))
        .collect();
    Ok(Json(responses))
}

async fn admin_import_from_db(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let account = migration::import_from_db(None).await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    // [FIX #820] 导入后清除过期的会话绑定
    state.token_manager.clear_all_sessions();

    // [FIX #1166] 导入后立即加载
    let _ = state.token_manager.load_accounts().await;

    let current_id = state.account_service.get_current_id().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(to_account_response(&account, &current_id)))
}

#[derive(Deserialize)]
struct CustomDbRequest {
    path: String,
}

async fn admin_import_custom_db(
    State(state): State<AppState>,
    Json(payload): Json<CustomDbRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let path_buf = std::path::PathBuf::from(&payload.path);
    let canonical = std::fs::canonicalize(&path_buf).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse {
                error: format!("非法或不可访问的data库路径: {}", e),
            }),
        )
    })?;

    if !canonical.is_file() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse {
                error: "data库路径必须指向有效文件".to_string(),
            }),
        ));
    }

    let account = migration::import_from_custom_db_path(canonical.to_string_lossy().to_string())
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;

    // [FIX #820] 导入后清除过期的会话绑定
    state.token_manager.clear_all_sessions();

    // [FIX #1166] 导入后立即加载
    let _ = state.token_manager.load_accounts().await;

    let current_id = state.account_service.get_current_id().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(to_account_response(&account, &current_id)))
}

async fn admin_sync_account_from_db(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let index = account::load_account_index().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    let current_target = index.current_target_ide.as_deref();
    if current_target == Some("agy") {
        return Ok(Json(None));
    }

    // 逻辑参考自 sync_account_from_db command
    let db_refresh_token = match migration::get_refresh_token_from_db(current_target) {
        Ok(token) => token,
        Err(_e) => {
            return Ok(Json(None));
        }
    };
    let curr_account = account::get_current_account().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    if let Some(acc) = curr_account {
        if acc.token.refresh_token == db_refresh_token {
            return Ok(Json(None));
        }
    }

    let account = migration::import_from_db(current_target)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;

    let account_id = account.id.clone();
    account::set_current_account_id_with_target(&account_id, current_target).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    // [FIX #820] 同步后清除过期的会话绑定
    state.token_manager.clear_all_sessions();

    // [FIX #1166] 同步后立即重新加载 TokenManager
    let _ = state.token_manager.load_accounts().await;

    let current_id = state.account_service.get_current_id().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(Some(to_account_response(&account, &current_id))))
}

// --- CLI Sync Handlers ---

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CliSyncStatusRequest {
    app_type: crate::proxy::cli_sync::CliApp,
    proxy_url: String,
}

async fn admin_get_cli_sync_status(
    Json(payload): Json<CliSyncStatusRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::proxy::cli_sync::get_cli_sync_status(payload.app_type, payload.proxy_url)
        .await
        .map(Json)
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CliSyncRequest {
    app_type: crate::proxy::cli_sync::CliApp,
    proxy_url: String,
    api_key: String,
    pub model: Option<String>,
}

async fn admin_execute_cli_sync(
    Json(payload): Json<CliSyncRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::proxy::cli_sync::execute_cli_sync(
        payload.app_type,
        payload.proxy_url,
        payload.api_key,
        payload.model,
    )
    .await
    .map(|_| StatusCode::OK)
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CliRestoreRequest {
    app_type: crate::proxy::cli_sync::CliApp,
}

async fn admin_execute_cli_restore(
    Json(payload): Json<CliRestoreRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::proxy::cli_sync::execute_cli_restore(payload.app_type)
        .await
        .map(|_| StatusCode::OK)
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CliConfigContentRequest {
    app_type: crate::proxy::cli_sync::CliApp,
    file_name: Option<String>,
}

async fn admin_get_cli_config_content(
    Json(payload): Json<CliConfigContentRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::proxy::cli_sync::get_cli_config_content(payload.app_type, payload.file_name)
        .await
        .map(Json)
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })
}

#[derive(Deserialize)]
struct OAuthParams {
    code: String,
    #[allow(dead_code)]
    state: Option<String>,
    #[allow(dead_code)]
    scope: Option<String>,
}

async fn handle_oauth_callback(
    Query(params): Query<OAuthParams>,
    headers: HeaderMap,
    State(state): State<AppState>,
) -> Result<Html<String>, StatusCode> {
    let code = params.code;

    // Exchange token
    let port = state.security.read().await.port;
    let host = headers.get("host").and_then(|h| h.to_str().ok());
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|h| h.to_str().ok());
    let redirect_uri = get_oauth_redirect_uri(port, host, proto);

    match state
        .token_manager
        .exchange_code(&code, &redirect_uri)
        .await
    {
        Ok(refresh_token) => {
            match state.token_manager.get_user_info(&refresh_token).await {
                Ok(user_info) => {
                    let email = user_info.email;
                    if let Err(e) = state
                        .token_manager
                        .add_account(&email, &refresh_token)
                        .await
                    {
                        error!("Failed to add account: {}", e);
                        return Ok(Html(format!(
                            r#"<html><body><h1>Authorization Failed</h1><p>Failed to save account: {}</p></body></html>"#,
                            e
                        )));
                    }
                }
                Err(e) => {
                    error!("Failed to get user info: {}", e);
                    return Ok(Html(format!(
                        r#"<html><body><h1>Authorization Failed</h1><p>Failed to get user info: {}</p></body></html>"#,
                        e
                    )));
                }
            }

            // Success HTML
            Ok(Html(format!(
                r#"
                <!DOCTYPE html>
                <html lang="en">
                <head>
                    <meta charset="UTF-8">
                    <meta name="viewport" content="width=device-width, initial-scale=1.0">
                    <title>Authorization Successful • Antigravity Shield</title>
                    <style>
                        @import url('https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&display=swap');
                        :root {{
                            --bg-color: #090D16;
                            --card-bg: rgba(17, 24, 39, 0.82);
                            --card-border: rgba(255, 255, 255, 0.08);
                            --primary: #3B82F6;
                            --primary-glow: rgba(59, 130, 246, 0.28);
                            --success: #10B981;
                            --success-glow: rgba(16, 185, 129, 0.35);
                            --text-main: #F8FAFC;
                            --text-muted: #94A3B8;
                        }}
                        * {{
                            box-sizing: border-box;
                            margin: 0;
                            padding: 0;
                        }}
                        body {{
                            font-family: 'Inter', -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, Helvetica, Arial, sans-serif;
                            background-color: var(--bg-color);
                            background-image: 
                                radial-gradient(circle at 50% 15%, rgba(59, 130, 246, 0.16), transparent 50%),
                                radial-gradient(circle at 85% 80%, rgba(16, 185, 129, 0.12), transparent 45%),
                                radial-gradient(circle at 15% 85%, rgba(99, 102, 241, 0.12), transparent 45%);
                            min-height: 100vh;
                            display: flex;
                            align-items: center;
                            justify-content: center;
                            color: var(--text-main);
                            padding: 24px;
                            overflow: hidden;
                            position: relative;
                        }}
                        body::before {{
                            content: '';
                            position: absolute;
                            inset: 0;
                            background-size: 32px 32px;
                            background-image: 
                                linear-gradient(to right, rgba(255, 255, 255, 0.02) 1px, transparent 1px),
                                linear-gradient(to bottom, rgba(255, 255, 255, 0.02) 1px, transparent 1px);
                            mask-image: radial-gradient(circle at 50% 50%, black 40%, transparent 80%);
                            -webkit-mask-image: radial-gradient(circle at 50% 50%, black 40%, transparent 80%);
                            pointer-events: none;
                        }}
                        .container {{
                            width: 100%;
                            max-width: 480px;
                            position: relative;
                            z-index: 1;
                            animation: slideUp 0.6s cubic-bezier(0.16, 1, 0.3, 1) forwards;
                        }}
                        .card {{
                            background: var(--card-bg);
                            border: 1px solid var(--card-border);
                            backdrop-filter: blur(24px);
                            -webkit-backdrop-filter: blur(24px);
                            border-radius: 24px;
                            padding: 38px 32px;
                            text-align: center;
                            box-shadow: 
                                0 25px 50px -12px rgba(0, 0, 0, 0.65),
                                0 0 0 1px rgba(255, 255, 255, 0.05),
                                0 0 40px -10px var(--primary-glow);
                            position: relative;
                            overflow: hidden;
                        }}
                        .card::before {{
                            content: '';
                            position: absolute;
                            top: 0;
                            left: 0;
                            right: 0;
                            height: 2px;
                            background: linear-gradient(90deg, transparent, #38BDF8, #10B981, transparent);
                            opacity: 0.9;
                        }}
                        .icon-wrapper {{
                            width: 80px;
                            height: 80px;
                            margin: 0 auto 20px;
                            border-radius: 50%;
                            background: rgba(16, 185, 129, 0.1);
                            border: 1px solid rgba(16, 185, 129, 0.25);
                            display: flex;
                            align-items: center;
                            justify-content: center;
                            position: relative;
                            box-shadow: 0 0 32px var(--success-glow);
                        }}
                        .icon-wrapper::after {{
                            content: '';
                            position: absolute;
                            inset: -6px;
                            border-radius: 50%;
                            border: 1px solid rgba(16, 185, 129, 0.2);
                            animation: pulseRing 2.5s cubic-bezier(0.215, 0.61, 0.355, 1) infinite;
                        }}
                        .checkmark-svg {{
                            width: 44px;
                            height: 44px;
                        }}
                        .checkmark-circle {{
                            stroke: #10B981;
                            stroke-width: 2.5;
                            stroke-dasharray: 166;
                            stroke-dashoffset: 166;
                            animation: stroke 0.6s cubic-bezier(0.65, 0, 0.45, 1) forwards;
                        }}
                        .checkmark-check {{
                            stroke: #34D399;
                            stroke-width: 3.2;
                            stroke-linecap: round;
                            stroke-linejoin: round;
                            stroke-dasharray: 48;
                            stroke-dashoffset: 48;
                            animation: stroke 0.4s cubic-bezier(0.65, 0, 0.45, 1) 0.5s forwards;
                        }}
                        .badge {{
                            display: inline-flex;
                            align-items: center;
                            gap: 8px;
                            background: rgba(16, 185, 129, 0.12);
                            border: 1px solid rgba(16, 185, 129, 0.25);
                            padding: 6px 14px;
                            border-radius: 9999px;
                            font-size: 13px;
                            font-weight: 500;
                            color: #34D399;
                            margin-bottom: 14px;
                        }}
                        .badge-dot {{
                            width: 6px;
                            height: 6px;
                            border-radius: 50%;
                            background-color: #10B981;
                            box-shadow: 0 0 8px #10B981;
                        }}
                        h1 {{
                            font-size: 22px;
                            font-weight: 700;
                            letter-spacing: -0.02em;
                            color: #FFFFFF;
                            margin-bottom: 8px;
                        }}
                        p {{
                            font-size: 14px;
                            line-height: 1.55;
                            color: var(--text-muted);
                            margin-bottom: 20px;
                        }}
                        .fallback-box {{
                            background-color: rgba(255, 255, 255, 0.03);
                            padding: 16px;
                            border-radius: 14px;
                            border: 1px dashed rgba(255, 255, 255, 0.12);
                            text-align: left;
                            margin-top: 18px;
                        }}
                        .fallback-title {{
                            font-weight: 600;
                            font-size: 13px;
                            color: #F1F5F9;
                            margin-bottom: 4px;
                            display: block;
                        }}
                        .fallback-text {{
                            font-size: 12px;
                            color: var(--text-muted);
                            margin-bottom: 12px;
                            display: block;
                            line-height: 1.4;
                        }}
                        .copy-btn {{
                            width: 100%;
                            padding: 10px 16px;
                            background: rgba(255, 255, 255, 0.08);
                            color: #FFFFFF;
                            font-family: inherit;
                            font-size: 13px;
                            font-weight: 600;
                            border: 1px solid rgba(255, 255, 255, 0.12);
                            border-radius: 10px;
                            cursor: pointer;
                            display: inline-flex;
                            align-items: center;
                            justify-content: center;
                            gap: 8px;
                            transition: all 0.2s cubic-bezier(0.4, 0, 0.2, 1);
                        }}
                        .copy-btn:hover {{
                            background: rgba(255, 255, 255, 0.14);
                            transform: translateY(-1px);
                        }}
                        .copy-btn:active {{
                            transform: translateY(0);
                        }}
                        @keyframes stroke {{
                            100% {{ stroke-dashoffset: 0; }}
                        }}
                        @keyframes slideUp {{
                            from {{ opacity: 0; transform: translateY(24px) scale(0.98); }}
                            to {{ opacity: 1; transform: translateY(0) scale(1); }}
                        }}
                        @keyframes pulseRing {{
                            0% {{ transform: scale(0.95); opacity: 0.8; }}
                            50% {{ transform: scale(1.15); opacity: 0.15; }}
                            100% {{ transform: scale(0.95); opacity: 0.8; }}
                        }}
                        @media (prefers-reduced-motion: reduce) {{
                            *, *::before, *::after {{
                                animation-duration: 0.01ms !important;
                                animation-iteration-count: 1 !important;
                                transition-duration: 0.01ms !important;
                            }}
                        }}
                    </style>
                </head>
                <body>
                    <div class="container">
                        <div class="card">
                            <div class="icon-wrapper">
                                <svg class="checkmark-svg" viewBox="0 0 52 52" fill="none">
                                    <circle class="checkmark-circle" cx="26" cy="26" r="23" />
                                    <path class="checkmark-check" d="M14.5 27.5L22 35L37.5 19" />
                                </svg>
                            </div>
                            
                            <div class="badge">
                                <span class="badge-dot"></span>
                                <span>Authorized & Saved</span>
                            </div>

                            <h1>Authorization Successful</h1>
                            <p>You can close this window now. The application should refresh automatically.</p>
                            
                            <div class="fallback-box">
                                <span class="fallback-title">Did it not refresh?</span>
                                <span class="fallback-text">If the application is running in a remote or containerized environment, you can copy the link below:</span>
                                <button onclick="copyUrl()" class="copy-btn" id="copyBtn">Copy Completion Link</button>
                            </div>
                        </div>
                    </div>
                    <script>
                        if (window.opener) {{
                            try {{
                                window.opener.postMessage({{
                                    type: 'oauth-success',
                                    message: 'login success'
                                }}, '*');
                            }} catch (e) {{}}
                        }}

                        function copyUrl() {{
                            navigator.clipboard.writeText(window.location.href).then(() => {{
                                const btn = document.getElementById('copyBtn');
                                const originalText = btn.innerText;
                                btn.innerText = 'Link Copied!';
                                btn.style.backgroundColor = '#10B981';
                                setTimeout(() => {{
                                    btn.innerText = originalText;
                                    btn.style.backgroundColor = '';
                                }}, 2000);
                            }});
                        }}
                    </script>
                </body>
                </html>
            "#
            )))
        }
        Err(e) => {
            error!("OAuth exchange failed: {}", e);
            Ok(Html(format!(
                r#"<html><body><h1>Authorization Failed</h1><p>Error: {}</p></body></html>"#,
                e
            )))
        }
    }
}

// ── Antigravity Shield Live Remote Mobile Handlers ──

#[derive(Deserialize, Default)]
struct MobileViewQuery {
    token: Option<String>,
}

fn is_authorized_mobile_token(token: &str, sec: &crate::proxy::ProxySecurityConfig) -> bool {
    let token = token.trim();
    if token.is_empty() {
        return false;
    }
    if !sec.api_key.is_empty() && token == sec.api_key {
        return true;
    }
    if let Some(admin_pwd) = &sec.admin_password {
        if !admin_pwd.is_empty() && token == admin_pwd {
            return true;
        }
    }
    if let Ok(Some(_)) = crate::modules::user_token_db::get_token_by_value(token) {
        return true;
    }
    false
}

fn extract_mobile_auth_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer ").or(Some(s)))
        .or_else(|| {
            headers
                .get("x-api-key")
                .and_then(|h| h.to_str().ok())
        })
        .map(|s| s.trim().to_string())
}

async fn handle_mobile_view(
    State(state): State<AppState>,
    Query(params): Query<MobileViewQuery>,
) -> impl IntoResponse {
    let token = params.token.unwrap_or_default();
    let sec = state.security.read().await.clone();

    // If token provided in query params, validate strictly against secret config
    if !token.is_empty() && !is_authorized_mobile_token(&token, &sec) {
        return (
            StatusCode::UNAUTHORIZED,
            Html(r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1.0">
  <title>Unauthorized • Antigravity Shield</title>
  <style>
    body { background: #070b14; color: #f8fafc; font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif; display: flex; align-items: center; justify-content: center; height: 100vh; margin: 0; padding: 20px; box-sizing: border-box; text-align: center; }
    .card { background: rgba(15, 23, 42, 0.85); border: 1px solid rgba(239, 68, 68, 0.4); box-shadow: 0 10px 25px -5px rgba(239, 68, 68, 0.2); padding: 32px 24px; border-radius: 20px; max-width: 380px; width: 100%; backdrop-filter: blur(16px); }
    .icon { width: 52px; height: 52px; border-radius: 14px; background: rgba(239, 68, 68, 0.15); border: 1px solid rgba(239, 68, 68, 0.3); display: flex; align-items: center; justify-content: center; font-size: 26px; margin: 0 auto 16px; }
    h1 { color: #f87171; font-size: 19px; font-weight: 700; margin: 0 0 10px; }
    p { color: #94a3b8; font-size: 13.5px; line-height: 1.6; margin: 0; }
  </style>
</head>
<body>
  <div class="card">
    <div class="icon">🔒</div>
    <h1>401 Unauthorized</h1>
    <p>Invalid or expired pairing token.<br>Please scan the secure QR code from your Antigravity Shield desktop app.</p>
  </div>
</body>
</html>"#.to_string()),
        ).into_response();
    }

    (
        StatusCode::OK,
        Html(crate::modules::remote_mobile::render_mobile_view_html(&token)),
    ).into_response()
}

async fn handle_get_mobile_sessions(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let sec = state.security.read().await.clone();
    let token = extract_mobile_auth_token(&headers).unwrap_or_default();
    if !is_authorized_mobile_token(&token, &sec) {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(ErrorResponse {
                error: "Unauthorized: Invalid or missing pairing token".to_string(),
            }),
        ));
    }
    let sessions = crate::modules::remote_mobile::scan_mobile_sessions(30);
    Ok(Json(sessions))
}

async fn handle_get_mobile_session_detail(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(session_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let sec = state.security.read().await.clone();
    let token = extract_mobile_auth_token(&headers).unwrap_or_default();
    if !is_authorized_mobile_token(&token, &sec) {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(ErrorResponse {
                error: "Unauthorized: Invalid or missing pairing token".to_string(),
            }),
        ));
    }
    match crate::modules::remote_mobile::get_session_detail(&session_id) {
        Some(detail) => Ok(Json(detail)),
        None => Err((
            StatusCode::NOT_FOUND,
            Json(ErrorResponse {
                error: "Session not found".to_string(),
            }),
        )),
    }
}

async fn handle_mobile_chat_submit(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<crate::modules::remote_mobile::MobileChatInput>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let sec = state.security.read().await.clone();
    let token = extract_mobile_auth_token(&headers).unwrap_or_default();
    if !is_authorized_mobile_token(&token, &sec) {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(ErrorResponse {
                error: "Unauthorized: Invalid or missing pairing token".to_string(),
            }),
        ));
    }
    crate::modules::remote_mobile::append_mobile_message(&payload)
        .map(|_| StatusCode::OK)
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })
}

#[derive(Deserialize, Default)]
struct WebOAuthClientQuery {
    #[serde(
        default,
        alias = "client_key",
        alias = "clientKey",
        alias = "oauthClientKey"
    )]
    oauth_client_key: Option<String>,
}

async fn admin_prepare_oauth_url_web(
    Query(client_query): Query<WebOAuthClientQuery>,
    headers: HeaderMap,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<ErrorResponse>)> {
    let port = state.security.read().await.port;
    let host = headers.get("host").and_then(|h| h.to_str().ok());
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|h| h.to_str().ok());
    let redirect_uri = get_oauth_redirect_uri(port, host, proto);

    let state_str = uuid::Uuid::new_v4().to_string();

    // Initialize: 授权流status，以及后台handle器
    let (auth_url, mut code_rx) = crate::modules::oauth_server::prepare_oauth_flow_manually(
        redirect_uri.clone(),
        state_str.clone(),
        client_query.oauth_client_key,
    )
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    // 启动后台任务handle回调/手动提交的代码
    let token_manager = state.token_manager.clone();
    let redirect_uri_clone = redirect_uri.clone();
    tokio::spawn(async move {
        match code_rx.recv().await {
            Some(Ok(code)) => {
                crate::modules::logger::log_info(
                    "Consuming manually submitted OAuth code in background",
                );
                // 为 Web 回调提供简化的后端handle流程
                match crate::modules::oauth::exchange_code(&code, &redirect_uri_clone).await {
                    Ok(token_resp) => {
                        // Success! Now add/upsert account
                        if let Some(refresh_token) = &token_resp.refresh_token {
                            match token_manager.get_user_info(refresh_token).await {
                                Ok(user_info) => {
                                    if let Err(e) = token_manager
                                        .add_account(&user_info.email, refresh_token)
                                        .await
                                    {
                                        crate::modules::logger::log_error(&format!(
                                            "Failed to save account in background OAuth: {}",
                                            e
                                        ));
                                    } else {
                                        crate::modules::logger::log_info(&format!(
                                            "Successfully added account {} via background OAuth",
                                            user_info.email
                                        ));
                                    }
                                }
                                Err(e) => {
                                    crate::modules::logger::log_error(&format!(
                                        "Failed to fetch user info in background OAuth: {}",
                                        e
                                    ));
                                }
                            }
                        } else {
                            crate::modules::logger::log_error(
                                "Background OAuth error: Google did not return a refresh_token.",
                            );
                        }
                    }
                    Err(e) => {
                        crate::modules::logger::log_error(&format!(
                            "Background OAuth exchange failed: {}",
                            e
                        ));
                    }
                }
            }
            Some(Err(e)) => {
                crate::modules::logger::log_error(&format!("Background OAuth flow error: {}", e));
            }
            None => {
                crate::modules::logger::log_info("Background OAuth flow channel closed");
            }
        }
    });

    Ok(Json(serde_json::json!({
        "url": auth_url,
        "state": state_str
    })))
}

/// Helper functions：get OAuth 重定向 URI
/// 强制使用 localhost，以绕过 Google 2.0 政策对 IP 地址和非 HTTPS 环境的拦截。
/// 只有在显式set了 ABV_PUBLIC_URL (例如userconfig了 HTTPS 域名) 时才会使用外部地址。
fn get_oauth_redirect_uri(port: u16, _host: Option<&str>, _proto: Option<&str>) -> String {
    if let Ok(public_url) = std::env::var("ABV_PUBLIC_URL") {
        let base = public_url.trim_end_matches('/');
        format!("{}/auth/callback", base)
    } else {
        // 强制return localhost。远程部署时，user可通过回填功能完成授权。
        format!("http://localhost:{}/auth/callback", port)
    }
}

// ============================================================================
// Security / IP Management Handlers
// ============================================================================

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IpAccessLogQuery {
    #[serde(default = "default_page")]
    page: usize,
    #[serde(default = "default_page_size")]
    page_size: usize,
    search: Option<String>,
    #[serde(default)]
    blocked_only: bool,
}

fn default_page() -> usize {
    1
}
fn default_page_size() -> usize {
    50
}

#[derive(Serialize)]
struct IpAccessLogResponse {
    logs: Vec<crate::modules::security_db::IpAccessLog>,
    total: usize,
}

async fn admin_get_ip_access_logs(
    Query(q): Query<IpAccessLogQuery>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let offset = (q.page.max(1) - 1) * q.page_size;
    let logs =
        security_db::get_ip_access_logs(q.page_size, offset, q.search.as_deref(), q.blocked_only)
            .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;

    let total = logs.len(); // Simple total

    Ok(Json(IpAccessLogResponse { logs, total }))
}

async fn admin_clear_ip_access_logs() -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)>
{
    security_db::clear_ip_access_logs().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(StatusCode::OK)
}

#[derive(Serialize)]
struct IpStatsResponse {
    total_requests: usize,
    unique_ips: usize,
    blocked_requests: usize,
    top_ips: Vec<crate::modules::security_db::IpRanking>,
}

async fn admin_get_ip_stats() -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let stats = security_db::get_ip_stats().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    let top_ips = security_db::get_top_ips(10, 24).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    let response = IpStatsResponse {
        total_requests: stats.total_requests as usize,
        unique_ips: stats.unique_ips as usize,
        blocked_requests: stats.blocked_count as usize,
        top_ips,
    };
    Ok(Json(response))
}

#[derive(Deserialize)]
struct IpTokenStatsQuery {
    limit: Option<usize>,
    hours: Option<i64>,
}

async fn admin_get_ip_token_stats(
    Query(q): Query<IpTokenStatsQuery>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let stats = proxy_db::get_token_usage_by_ip(q.limit.unwrap_or(100), q.hours.unwrap_or(720))
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    Ok(Json(stats))
}

async fn admin_get_ip_blacklist() -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let list = security_db::get_blacklist().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(list))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddBlacklistRequest {
    ip_pattern: String,
    reason: Option<String>,
    expires_at: Option<i64>,
}

async fn admin_add_ip_to_blacklist(
    Json(req): Json<AddBlacklistRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    security_db::add_to_blacklist(
        &req.ip_pattern,
        req.reason.as_deref(),
        req.expires_at,
        "manual",
    )
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    Ok(StatusCode::CREATED)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveIpRequest {
    ip_pattern: String,
}

async fn admin_remove_ip_from_blacklist(
    Query(q): Query<RemoveIpRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let entries = security_db::get_blacklist().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    if let Some(entry) = entries.iter().find(|e| e.ip_pattern == q.ip_pattern) {
        security_db::remove_from_blacklist(&entry.id).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    } else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(ErrorResponse {
                error: format!("IP pattern {} not found", q.ip_pattern),
            }),
        ));
    }

    Ok(StatusCode::OK)
}

async fn admin_clear_ip_blacklist() -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)>
{
    let entries = security_db::get_blacklist().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    for entry in entries {
        security_db::remove_from_blacklist(&entry.id).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    }
    Ok(StatusCode::OK)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckIpQuery {
    ip: String,
}

async fn admin_check_ip_in_blacklist(
    Query(q): Query<CheckIpQuery>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let result = security_db::is_ip_in_blacklist(&q.ip).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(serde_json::json!({ "result": result })))
}

async fn admin_get_ip_whitelist() -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let list = security_db::get_whitelist().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(list))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddWhitelistRequest {
    ip_pattern: String,
    description: Option<String>,
}

async fn admin_add_ip_to_whitelist(
    Json(req): Json<AddWhitelistRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    security_db::add_to_whitelist(&req.ip_pattern, req.description.as_deref()).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(StatusCode::CREATED)
}

async fn admin_remove_ip_from_whitelist(
    Query(q): Query<RemoveIpRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let entries = security_db::get_whitelist().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;

    if let Some(entry) = entries.iter().find(|e| e.ip_pattern == q.ip_pattern) {
        security_db::remove_from_whitelist(&entry.id).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    } else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(ErrorResponse {
                error: format!("IP pattern {} not found", q.ip_pattern),
            }),
        ));
    }
    Ok(StatusCode::OK)
}

async fn admin_clear_ip_whitelist() -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)>
{
    let entries = security_db::get_whitelist().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    for entry in entries {
        security_db::remove_from_whitelist(&entry.ip_pattern).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })?;
    }
    Ok(StatusCode::OK)
}

async fn admin_check_ip_in_whitelist(
    Query(q): Query<CheckIpQuery>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let result = security_db::is_ip_in_whitelist(&q.ip).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })?;
    Ok(Json(serde_json::json!({ "result": result })))
}

async fn admin_get_security_config(
    State(_state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let app_config = crate::modules::config::load_app_config().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )
    })?;

    Ok(Json(app_config.proxy.security_monitor))
}

#[derive(Deserialize)]
struct UpdateSecurityConfigWrapper {
    config: crate::proxy::config::SecurityMonitorConfig,
}

async fn admin_update_security_config(
    State(state): State<AppState>,
    Json(payload): Json<UpdateSecurityConfigWrapper>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let config = payload.config;
    let mut app_config = crate::modules::config::load_app_config().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )
    })?;

    app_config.proxy.security_monitor = config.clone();

    crate::modules::config::save_app_config(&app_config).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )
    })?;

    {
        let mut sec = state.security.write().await;
        *sec = crate::proxy::ProxySecurityConfig::from_proxy_config(&app_config.proxy);
        tracing::info!("[Security] Runtime security config hot-reloaded via Web API");
    }

    Ok(StatusCode::OK)
}

// --- Debug Console Handlers ---

async fn admin_enable_debug_console() -> impl IntoResponse {
    crate::modules::log_bridge::enable_log_bridge();
    StatusCode::OK
}

async fn admin_disable_debug_console() -> impl IntoResponse {
    crate::modules::log_bridge::disable_log_bridge();
    StatusCode::OK
}

async fn admin_is_debug_console_enabled() -> impl IntoResponse {
    Json(crate::modules::log_bridge::is_log_bridge_enabled())
}

async fn admin_get_debug_console_logs() -> impl IntoResponse {
    let logs = crate::modules::log_bridge::get_buffered_logs();
    Json(logs)
}

async fn admin_clear_debug_console_logs() -> impl IntoResponse {
    crate::modules::log_bridge::clear_log_buffer();
    StatusCode::OK
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpencodeSyncStatusRequest {
    proxy_url: String,
}

async fn admin_get_opencode_sync_status(
    Json(payload): Json<OpencodeSyncStatusRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::proxy::opencode_sync::get_opencode_sync_status(payload.proxy_url)
        .await
        .map(Json)
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })
}

async fn admin_get_opencode_families() -> impl IntoResponse {
    Json(crate::proxy::opencode_sync::get_canonical_families())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpencodeSyncRequest {
    proxy_url: String,
    api_key: String,
    #[serde(default)]
    sync_accounts: bool,
    pub models: Option<Vec<crate::proxy::opencode_sync::ModelInput>>,
}

async fn admin_execute_opencode_sync(
    Json(payload): Json<OpencodeSyncRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::proxy::opencode_sync::execute_opencode_sync(
        payload.proxy_url,
        payload.api_key,
        Some(payload.sync_accounts),
        payload.models,
    )
    .await
    .map(|_| StatusCode::OK)
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })
}

async fn admin_execute_opencode_restore(
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::proxy::opencode_sync::execute_opencode_restore()
        .await
        .map(|_| StatusCode::OK)
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetOpencodeConfigRequest {
    file_name: Option<String>,
}

async fn admin_get_opencode_config_content(
    Json(payload): Json<GetOpencodeConfigRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    let file_name = payload.file_name;
    tokio::task::spawn_blocking(move || {
        crate::proxy::opencode_sync::read_opencode_config_content(file_name)
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: e.to_string(),
            }),
        )
    })?
    .map(Json)
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error: e }),
        )
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpencodeClearRequest {
    proxy_url: Option<String>,
    clear_legacy: Option<bool>,
}

async fn admin_execute_opencode_clear(
    Json(payload): Json<OpencodeClearRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::proxy::opencode_sync::execute_opencode_clear(payload.proxy_url, payload.clear_legacy)
        .await
        .map(|_| StatusCode::OK)
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })
}

// ── Droid (Factory CLI) Sync Admin Handlers ──

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DroidSyncStatusRequest {
    proxy_url: String,
}

async fn admin_get_droid_sync_status(
    Json(payload): Json<DroidSyncStatusRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::proxy::droid_sync::get_droid_sync_status(payload.proxy_url)
        .await
        .map(Json)
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DroidSyncRequest {
    custom_models: Vec<serde_json::Value>,
}

async fn admin_execute_droid_sync(
    Json(payload): Json<DroidSyncRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::proxy::droid_sync::execute_droid_sync(payload.custom_models)
        .await
        .map(|count| Json(serde_json::json!({ "added": count })))
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })
}

async fn admin_execute_droid_restore(
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::proxy::droid_sync::execute_droid_restore()
        .await
        .map(|_| StatusCode::OK)
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })
}

async fn admin_get_droid_config_content(
) -> Result<impl IntoResponse, (StatusCode, Json<ErrorResponse>)> {
    crate::proxy::droid_sync::get_droid_config_content()
        .await
        .map(Json)
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse { error: e }),
            )
        })
}

#[cfg(test)]
mod image_scheduler_tests {
    use super::{build_image_scheduler, ImagePermit, ImageScheduler};
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::{mpsc, oneshot, Semaphore};
    use tokio::task::JoinSet;

    async fn acquire(scheduler: &Arc<ImageScheduler>, account_ids: &[String]) -> ImagePermit {
        let mut changes = scheduler.subscribe_changes();
        loop {
            changes.borrow_and_update();
            for account_id in account_ids {
                if let Some(permit) = scheduler.try_acquire(account_id) {
                    return permit;
                }
            }
            changes.changed().await.unwrap();
        }
    }

    #[tokio::test]
    async fn task_image_scheduler_enforces_each_account_capacity_and_queues_excess() {
        let account_ids: Vec<String> = (0..3).map(|index| format!("account-{index}")).collect();
        let scheduler = build_image_scheduler(account_ids.clone(), 2);
        let release_gate = std::sync::Arc::new(Semaphore::new(0));
        let (started_tx, mut started_rx) = mpsc::channel(8);
        let mut tasks = JoinSet::new();

        for task_index in 0..8 {
            let scheduler = scheduler.clone();
            let account_ids = account_ids.clone();
            let release_gate = release_gate.clone();
            let started_tx = started_tx.clone();
            tasks.spawn(async move {
                let permit = acquire(&scheduler, &account_ids).await;
                started_tx
                    .send((task_index, permit.account_id.clone()))
                    .await
                    .unwrap();
                let release = release_gate.acquire().await.unwrap();
                release.forget();
            });
        }
        drop(started_tx);

        let mut per_account = HashMap::new();
        for _ in 0..6 {
            let (_, account_id) = tokio::time::timeout(Duration::from_secs(1), started_rx.recv())
                .await
                .unwrap()
                .unwrap();
            *per_account.entry(account_id).or_insert(0) += 1;
        }
        assert_eq!(per_account.len(), 3);
        assert!(per_account.values().all(|count| *count == 2));
        assert_eq!(scheduler.available_slots(), 0);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), started_rx.recv())
                .await
                .is_err()
        );

        release_gate.add_permits(1);
        tasks.join_next().await.unwrap().unwrap();
        tokio::time::timeout(Duration::from_secs(1), started_rx.recv())
            .await
            .unwrap()
            .unwrap();
        release_gate.add_permits(8);
        while let Some(task) = tasks.join_next().await {
            task.unwrap();
        }
    }

    #[tokio::test]
    async fn task_image_permits_release_and_account_sync_preserves_inflight_usage() {
        let account_ids = vec!["account-1".to_string()];
        let scheduler = build_image_scheduler(account_ids.clone(), 1);
        let mut tasks = JoinSet::new();

        let success_scheduler = scheduler.clone();
        let success_accounts = account_ids.clone();
        tasks.spawn(async move {
            let _permit = acquire(&success_scheduler, &success_accounts).await;
            Ok::<(), ()>(())
        });
        assert!(tasks.join_next().await.unwrap().unwrap().is_ok());
        assert_eq!(scheduler.available_slots(), 1);

        let failure_scheduler = scheduler.clone();
        let failure_accounts = account_ids.clone();
        tasks.spawn(async move {
            let _permit = acquire(&failure_scheduler, &failure_accounts).await;
            Err::<(), ()>(())
        });
        assert!(tasks.join_next().await.unwrap().unwrap().is_err());
        assert_eq!(scheduler.available_slots(), 1);

        let (acquired_tx, acquired_rx) = oneshot::channel();
        let cancelled_scheduler = scheduler.clone();
        let cancelled_accounts = account_ids.clone();
        let cancelled = tokio::spawn(async move {
            let _permit = acquire(&cancelled_scheduler, &cancelled_accounts).await;
            let _ = acquired_tx.send(());
            std::future::pending::<()>().await;
        });
        acquired_rx.await.unwrap();
        assert_eq!(scheduler.in_use_for("account-1"), 1);
        cancelled.abort();
        assert!(cancelled.await.unwrap_err().is_cancelled());
        assert_eq!(scheduler.available_slots(), 1);

        let permit = acquire(&scheduler, &account_ids).await;
        scheduler.sync_accounts(Vec::new());
        scheduler.sync_accounts(account_ids.clone());
        assert!(scheduler.try_acquire("account-1").is_none());
        drop(permit);
        assert_eq!(scheduler.available_slots(), 1);
    }
}
