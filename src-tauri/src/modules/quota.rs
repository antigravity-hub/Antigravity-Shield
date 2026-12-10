// Antigravity Shield — AI Proxy & Fleet Management Engine
// Repository: https://github.com/antigravity-hub/Antigravity-Shield

use crate::models::QuotaData;
use crate::modules::config;
use rquest;
use serde::{Deserialize, Serialize};
use serde_json::json;

// Quota API endpoints (Official Google Cloud Code production API, daily prioritized for consumer tokens)
const QUOTA_API_ENDPOINTS: [&str; 2] = [
    "https://daily-cloudcode-pa.googleapis.com/v1internal:fetchAvailableModels",
    "https://cloudcode-pa.googleapis.com/v1internal:fetchAvailableModels",
];

// Quota Summary API endpoints (weekly + 5h grouped quota)
const QUOTA_SUMMARY_ENDPOINTS: [&str; 2] = [
    "https://daily-cloudcode-pa.googleapis.com/v1internal:retrieveUserQuotaSummary",
    "https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuotaSummary",
];

/// Critical retry threshold: considered near recovery when quota reaches 95%
const NEAR_READY_THRESHOLD: i32 = 95;
const MAX_RETRIES: u32 = 3;
const RETRY_DELAY_SECS: u64 = 30;

#[derive(Debug, Serialize, Deserialize)]
struct QuotaResponse {
    models: std::collections::HashMap<String, ModelInfo>,
    #[serde(rename = "deprecatedModelIds")]
    deprecated_model_ids: Option<std::collections::HashMap<String, DeprecatedModelInfo>>,
}

#[derive(Debug, Serialize, Deserialize)]
struct DeprecatedModelInfo {
    #[serde(rename = "newModelId")]
    new_model_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct ModelInfo {
    #[serde(rename = "quotaInfo")]
    quota_info: Option<QuotaInfo>,
    #[serde(rename = "displayName")]
    display_name: Option<String>,
    #[serde(rename = "supportsImages")]
    supports_images: Option<bool>,
    #[serde(rename = "supportsThinking")]
    supports_thinking: Option<bool>,
    #[serde(rename = "thinkingBudget")]
    thinking_budget: Option<i32>,
    recommended: Option<bool>,
    #[serde(rename = "maxTokens")]
    max_tokens: Option<i32>,
    #[serde(rename = "maxOutputTokens")]
    max_output_tokens: Option<i32>,
    #[serde(rename = "supportedMimeTypes")]
    supported_mime_types: Option<std::collections::HashMap<String, bool>>,
}

#[derive(Debug, Serialize, Deserialize)]
struct QuotaInfo {
    #[serde(rename = "remainingFraction")]
    remaining_fraction: Option<f64>,
    #[serde(rename = "resetTime")]
    reset_time: Option<String>,
}

/// Convert remaining fraction (0.0 ..= 1.0) to percentage with strict non-rounding ceiling.
/// If any quota has been consumed (fraction < 1.0), it never rounds up to 100%.
#[inline]
pub fn calculate_safe_percentage(remaining_fraction: f64) -> i32 {
    if remaining_fraction >= 1.0 {
        100
    } else if remaining_fraction <= 0.0 {
        0
    } else {
        let raw = (remaining_fraction * 100.0).round() as i32;
        raw.min(99).max(1)
    }
}

// ---- retrieveUserQuotaSummary response反序列化结构 ----

#[derive(Debug, Deserialize)]
struct QuotaSummaryResponse {
    groups: Vec<QuotaSummaryGroup>,
}

#[derive(Debug, Deserialize)]
struct QuotaSummaryGroup {
    #[serde(rename = "displayName")]
    display_name: Option<String>,
    description: Option<String>,
    buckets: Vec<QuotaSummaryBucket>,
}

#[derive(Debug, Deserialize)]
struct QuotaSummaryBucket {
    #[serde(rename = "bucketId")]
    bucket_id: Option<String>,
    window: Option<String>,
    #[serde(rename = "remainingFraction")]
    remaining_fraction: Option<f64>,
    #[serde(rename = "resetTime")]
    reset_time: Option<String>,
    #[serde(rename = "displayName")]
    display_name: Option<String>,
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LoadProjectResponse {
    #[serde(rename = "cloudaicompanionProject")]
    project_id: Option<String>,
    #[serde(rename = "currentTier")]
    current_tier: Option<Tier>,
    #[serde(rename = "paidTier")]
    paid_tier: Option<Tier>,
    #[serde(rename = "allowedTiers")]
    allowed_tiers: Option<Vec<Tier>>,
    #[serde(rename = "ineligibleTiers")]
    ineligible_tiers: Option<Vec<IneligibleTier>>,
}

#[derive(Debug, Deserialize)]
struct IneligibleTier {
    #[allow(dead_code)]
    #[serde(rename = "reasonCode")]
    reason_code: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Tier {
    #[allow(dead_code)]
    is_default: Option<bool>,
    id: Option<String>,
    #[allow(dead_code)]
    #[serde(rename = "quotaTier")]
    quota_tier: Option<String>,
    name: Option<String>,
    #[allow(dead_code)]
    slug: Option<String>,
}

/// Get shared HTTP Client (15s timeout) for pure info fetching (No JA3)
pub(crate) async fn create_standard_client(account_id: Option<&str>) -> rquest::Client {
    if let Some(pool) = crate::proxy::proxy_pool::get_global_proxy_pool() {
        pool.get_effective_standard_client(account_id, 15).await
    } else {
        crate::utils::http::get_standard_client()
    }
}

/// Get shared HTTP Client (60s timeout) for pure info fetching (No JA3)
#[allow(dead_code)] // 预留给预热/后台任务调用
async fn create_long_standard_client(account_id: Option<&str>) -> rquest::Client {
    if let Some(pool) = crate::proxy::proxy_pool::get_global_proxy_pool() {
        pool.get_effective_standard_client(account_id, 60).await
    } else {
        crate::utils::http::get_long_standard_client()
    }
}

const CLOUD_CODE_BASE_URL: &str = "https://daily-cloudcode-pa.googleapis.com";

pub fn get_quota_device_headers(account_id: Option<&str>) -> rquest::header::HeaderMap {
    if let Some(id) = account_id {
        if let Ok(acc) = crate::modules::account::load_account(id) {
            return crate::modules::device::get_account_device_headers(&acc);
        }
    }
    let mut headers = rquest::header::HeaderMap::new();
    if let Ok(cname) = rquest::header::HeaderValue::from_str("antigravity") {
        headers.insert("x-client-name", cname);
    }
    if let Ok(ver) = rquest::header::HeaderValue::from_str(&crate::constants::CURRENT_VERSION) {
        headers.insert("x-client-version", ver);
    }
    if let Some(id) = account_id {
        let mid = crate::modules::device::derive_account_machine_id(id);
        if let Ok(m) = rquest::header::HeaderValue::from_str(&mid) {
            headers.insert("x-machine-id", m);
        }
    }
    headers
}

/// Fetch project ID and subscription tier
async fn fetch_project_id(
    access_token: &str,
    email: &str,
    account_id: Option<&str>,
) -> (Option<String>, Option<String>) {
    let client = create_standard_client(account_id).await;
    let meta = json!({"metadata": {"ideType": "ANTIGRAVITY"}});

    let res = client
        .post(format!("{}/v1internal:loadCodeAssist", CLOUD_CODE_BASE_URL))
        .header(
            rquest::header::AUTHORIZATION,
            format!("Bearer {}", access_token),
        )
        .header(rquest::header::CONTENT_TYPE, "application/json")
        .header(
            rquest::header::USER_AGENT,
            crate::constants::UPSTREAM_HUB_USER_AGENT.as_str(),
        )
        .headers(get_quota_device_headers(account_id))
        .json(&meta)
        .send()
        .await;

    match res {
        Ok(res) => {
            if res.status().is_success() {
                if let Ok(data) = res.json::<LoadProjectResponse>().await {
                    let project_id = data.project_id.clone();

                    // Accurate Tier Classification based on Google API semantics:
                    // `currentTier` is the active operating subscription plan of the user.
                    // `paidTier` represents available upgrade plans (e.g. Google AI Pro/Ultra).
                    let mut subscription_tier = None;

                    // Check `paid_tier` first: Google now returns `currentTier: free-tier` alongside
                    // `paidTier: g1-pro-tier` (or `ultra`) for active Pro/Trial/Family subscribers.
                    if let Some(ref paid) = data.paid_tier {
                        let pid = paid.id.as_deref().unwrap_or("").to_lowercase();
                        let pname = paid.name.as_deref().unwrap_or("").to_lowercase();
                        if pid.contains("ultra") {
                            subscription_tier = Some("Google AI Ultra".to_string());
                        } else if pid == "g1-pro-tier" || pid.contains("pro") {
                            if pname.contains("trial") {
                                subscription_tier = Some("Google AI Pro (Trial)".to_string());
                            } else {
                                subscription_tier = Some("Google AI Pro".to_string());
                            }
                        } else if pid == "g1-plus-tier" || pid.contains("plus") {
                            subscription_tier = Some("Google AI Plus".to_string());
                        }
                    }

                    if subscription_tier.is_none() {
                        if let Some(ref current) = data.current_tier {
                            let cid = current.id.as_deref().unwrap_or("").to_lowercase();
                            if cid == "free-tier" {
                                subscription_tier = Some("Google AI Free".to_string());
                            } else if cid.contains("ultra") {
                                subscription_tier = Some("Google AI Ultra".to_string());
                            } else if cid == "g1-pro-tier" {
                                subscription_tier = Some("Google AI Pro".to_string());
                            } else if cid == "g1-plus-tier" || cid.contains("plus") {
                                subscription_tier = Some("Google AI Plus".to_string());
                            } else if cid.contains("enterprise") || cid.contains("standard") {
                                subscription_tier = Some("Google Cloud Enterprise".to_string());
                            } else if let Some(ref name) = current.name {
                                subscription_tier = Some(name.clone());
                            }
                        }
                    }

                    // Check if ineligible tiers indicate License #3501 or region restriction
                    let mut has_license_3501_ineligible = false;
                    if let Some(ref ineligibles) = data.ineligible_tiers {
                        if !ineligibles.is_empty() {
                            for it in ineligibles {
                                if let Some(ref code) = it.reason_code {
                                    let c = code.to_uppercase();
                                    if c.contains("3501") || c.contains("LOCATION") || c.contains("REGION") || c.contains("COUNTRY") || c.contains("GEOFENCE") {
                                        has_license_3501_ineligible = true;
                                        break;
                                    }
                                }
                            }
                            if subscription_tier.is_none() && ineligibles.len() > 0 {
                                has_license_3501_ineligible = true;
                            }
                        }
                    }

                    if has_license_3501_ineligible {
                        subscription_tier = Some("Restricted (License #3501)".to_string());
                    }

                    let is_ineligible = data.ineligible_tiers.is_some()
                        && !data.ineligible_tiers.as_ref().unwrap().is_empty();

                    if subscription_tier.is_none() {
                        if !is_ineligible {
                            subscription_tier = data
                                .paid_tier
                                .as_ref()
                                .and_then(|t| t.name.clone())
                                .or_else(|| data.paid_tier.as_ref().and_then(|t| t.id.clone()));
                        } else if let Some(mut allowed) = data.allowed_tiers {
                            if let Some(default_tier) =
                                allowed.iter_mut().find(|t| t.is_default == Some(true))
                            {
                                if let Some(name) = &default_tier.name {
                                    subscription_tier = Some(format!("{} (Restricted)", name));
                                } else if let Some(id) = &default_tier.id {
                                    subscription_tier = Some(format!("{} (Restricted)", id));
                                }
                            }
                        }
                    }

                    if let Some(ref tier) = subscription_tier {
                        crate::modules::logger::log_info(&format!(
                            "📊 [{}] Subscription identified successfully: {}",
                            email, tier
                        ));
                    }

                    return (project_id, subscription_tier);
                }
            } else {
                crate::modules::logger::log_warn(&format!(
                    "⚠️  [{}] loadCodeAssist failed: Status: {}",
                    email,
                    res.status()
                ));
            }
        }
        Err(e) => {
            crate::modules::logger::log_error(&format!(
                "❌ [{}] loadCodeAssist network error: {}",
                email, e
            ));
        }
    }

    (None, None)
}

/// Unified entry point for fetching account quota
pub async fn fetch_quota(
    access_token: &str,
    email: &str,
    account_id: Option<&str>,
) -> crate::error::AppResult<(QuotaData, Option<String>)> {
    fetch_quota_with_cache(access_token, email, None, account_id).await
}

/// Fetch quota with cache support
pub async fn fetch_quota_with_cache(
    access_token: &str,
    email: &str,
    cached_project_id: Option<&str>,
    account_id: Option<&str>,
) -> crate::error::AppResult<(QuotaData, Option<String>)> {
    use crate::error::AppError;

    // Load existing account record if available to preserve subscription tier and check restriction flags
    let mut existing_tier: Option<String> = None;
    let mut is_restricted_account = false;
    if let Some(acc_id) = account_id {
        if let Ok(existing_acc) = crate::modules::account::load_account(acc_id) {
            if let Some(ref q) = existing_acc.quota {
                existing_tier = q.subscription_tier.clone();
            }
            let check_restricted = |r: &str| {
                let lr = r.to_lowercase();
                lr.contains("3501")
                    || lr.contains("valid license")
                    || lr.contains("location is not supported")
                    || lr.contains("user location is not supported")
                    || lr.contains("geofenced")
                    || lr.contains("region restricted")
            };
            if let Some(ref r) = existing_acc.disabled_reason {
                if check_restricted(r) {
                    is_restricted_account = true;
                }
            }
            if let Some(ref r) = existing_acc.proxy_disabled_reason {
                if check_restricted(r) {
                    is_restricted_account = true;
                }
            }
        }
    }

    // Optimization: Skip loadCodeAssist call if project_id is cached AND tier is already Pro/Ultra,
    // otherwise re-check loadCodeAssist so Free/Trial upgrades or paidTier changes are detected.
    let should_recheck_tier = existing_tier.is_none()
        || existing_tier.as_deref() == Some("Google AI Free");
    let (project_id, mut subscription_tier) = if let Some(pid) = cached_project_id {
        if should_recheck_tier {
            let (fresh_pid, fresh_tier) = fetch_project_id(access_token, email, account_id).await;
            (fresh_pid.or_else(|| Some(pid.to_string())), fresh_tier.or_else(|| existing_tier.clone()))
        } else {
            (Some(pid.to_string()), existing_tier.clone())
        }
    } else {
        fetch_project_id(access_token, email, account_id).await
    };

    if subscription_tier.is_none() && existing_tier.is_some() {
        subscription_tier = existing_tier;
    }

    // We keep project_id to store in the DB, but we NO LONGER force inject it into payload if it's absent

    let client = create_standard_client(account_id).await;
    let payload = if let Some(ref pid) = project_id {
        json!({ "project": pid })
    } else {
        json!({}) // Empty payload fallback
    };

    let mut last_error: Option<AppError> = None;

    for (ep_idx, ep_url) in QUOTA_API_ENDPOINTS.iter().enumerate() {
        let has_next = ep_idx + 1 < QUOTA_API_ENDPOINTS.len();

        let mut current_payload = payload.clone();
        let mut retry_without_project = false;

        loop {
            match client
                .post(*ep_url)
                .bearer_auth(access_token)
                .header(
                    rquest::header::USER_AGENT,
                    crate::constants::UPSTREAM_HUB_USER_AGENT.as_str(),
                )
                .headers(get_quota_device_headers(account_id))
                .json(&current_payload)
                .send()
                .await
            {
                Ok(response) => {
                    // Convert HTTP error status to AppError
                    if let Err(_) = response.error_for_status_ref() {
                        let status = response.status();

                        // [FIX] 403 Forbidden handle：if is带有 project_id 的request，尝试剥离后retry
                        if status == rquest::StatusCode::FORBIDDEN {
                            if current_payload.get("project").is_some() && !retry_without_project {
                                crate::modules::logger::log_warn(&format!(
                                    "Quota fetch got 403 with project ID, retrying without project ID..."
                                ));
                                current_payload = json!({});
                                retry_without_project = true;
                                continue;
                            }

                            // [HARDENED M1] 隔离quota查询 403 error：记录瞬时告警，严禁标记account为 is_forbidden (Issue #2209, #3074)
                            let text = response.text().await.unwrap_or_default();

                            // Check for Google account verification requirement (VALIDATION_REQUIRED)
                            if text.contains("VALIDATION_REQUIRED") || text.contains("Verify your account to continue") {
                                let mut extracted_url = None;
                                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&text) {
                                    if let Some(details) = parsed.pointer("/error/details").and_then(|d| d.as_array()) {
                                        for detail in details {
                                            if let Some(meta) = detail.get("metadata") {
                                                if let Some(url) = meta.get("validation_url").and_then(|u| u.as_str()) {
                                                    extracted_url = Some(url.to_string());
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                }
                                crate::modules::logger::log_warn(&format!(
                                    "⚠️ [{}] Account requires Google verification (VALIDATION_REQUIRED). Setting validation_blocked flag.",
                                    email
                                ));
                                if let Some(acc_id) = account_id {
                                    let _ = crate::modules::account::set_account_validation_blocked(
                                        acc_id,
                                        true,
                                        Some("Verify your account to continue."),
                                        extracted_url.as_deref(),
                                    );
                                }
                            }

                            crate::modules::logger::log_warn(&format!(
                                "Quota fetch received 403 Forbidden (endpoint: {}). Recording transient warning; account is NOT marked forbidden. Response: {}",
                                ep_url, text
                            ));
                            last_error = Some(AppError::Network(
                                format!("Quota API 403 Forbidden (transient) at {}: {}", ep_url, text),
                                Some(403),
                            ));
                            if has_next {
                                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                                break;
                            }
                            return Err(last_error.unwrap());
                        }

                        let text = response.text().await.unwrap_or_default();

                        // Handle Google Baseline Quota Lockout (429 RESOURCE_EXHAUSTED) gracefully
                        if status == rquest::StatusCode::TOO_MANY_REQUESTS && text.contains("RESOURCE_EXHAUSTED") {
                            crate::modules::logger::log_warn(&format!(
                                "⚠️ [Quota] Account {} hit 429 RESOURCE_EXHAUSTED (Baseline quota reached). Marking models as depleted.",
                                email
                            ));
                            let now = chrono::Utc::now();
                            let reset_time = (now + chrono::Duration::hours(4)).to_rfc3339();
                            if let Some(acc_id) = account_id {
                                if let Ok(existing_acc) = crate::modules::account::load_account(acc_id) {
                                    if let Some(mut old_q) = existing_acc.quota {
                                        for m in old_q.models.iter_mut() {
                                            m.percentage = 0;
                                            m.reset_time = reset_time.clone();
                                        }
                                        old_q.last_updated = now.timestamp();
                                        return Ok((old_q, None));
                                    }
                                }
                            }
                        }

                        // 429/5xx: fallback to next endpoint
                        if has_next
                            && (status == rquest::StatusCode::TOO_MANY_REQUESTS
                                || status.is_server_error())
                        {
                            crate::modules::logger::log_warn(&format!(
                                "Quota API {} returned {}, falling back to next endpoint",
                                ep_url, status
                            ));
                            last_error =
                                Some(AppError::Unknown(format!("HTTP {} - {}", status, text)));
                            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                            break; // Break the inner retry loop, continue to next endpoint
                        }

                        return Err(AppError::Unknown(format!(
                            "API Error: {} - {}",
                            status, text
                        )));
                    }

                    if ep_idx > 0 {
                        crate::modules::logger::log_info(&format!(
                            "Quota API fallback succeeded at endpoint #{}",
                            ep_idx + 1
                        ));
                    }

                    let quota_response: QuotaResponse =
                        response.json().await.map_err(AppError::from)?;

                    let mut quota_data = QuotaData::new();

                    // Use debug level for detailed info to avoid console noise
                    tracing::debug!("Quota API returned {} models", quota_response.models.len());

                    for (name, info) in quota_response.models {
                        if let Some(quota_info) = info.quota_info {
                            let percentage = quota_info
                                .remaining_fraction
                                .map(calculate_safe_percentage)
                                .unwrap_or(0);

                            let reset_time = quota_info.reset_time.clone().unwrap_or_default();

                            // Only keep models we care about (exclude internal chat models)
                            if name.starts_with("gemini")
                                || name.starts_with("claude")
                                || name.starts_with("gpt")
                                || name.starts_with("image")
                                || name.starts_with("imagen")
                            {
                                let model_quota = crate::models::quota::ModelQuota {
                                    name,
                                    percentage,
                                    reset_time,
                                    display_name: info.display_name,
                                    supports_images: info.supports_images,
                                    supports_thinking: info.supports_thinking,
                                    thinking_budget: info.thinking_budget,
                                    recommended: info.recommended,
                                    max_tokens: info.max_tokens,
                                    max_output_tokens: info.max_output_tokens,
                                    supported_mime_types: info.supported_mime_types,
                                };
                                quota_data.add_model(model_quota);
                            }
                        }
                    }

                    // Parse deprecated model routing rules
                    if let Some(deprecated) = quota_response.deprecated_model_ids {
                        for (old_id, info) in deprecated {
                            // Register forwarding rules (including those mapping to gemini-pro-agent)
                            quota_data
                                .model_forwarding_rules
                                .insert(old_id, info.new_model_id);
                        }
                    }

                    // Best-effort: fetch grouped quota summary (weekly + 5h windows).
                    // Failure here must not block the primary quota result.
                    quota_data.quota_groups =
                        fetch_quota_summary(access_token, email, project_id.as_deref(), account_id)
                            .await;

                    // If quota_groups contains 5h or weekly bucket with exhausted quota (e.g. remainingFraction == 0.0),
                    // sync and enforce this on corresponding models so they reflect the real lockout!
                    if let Some(ref groups) = quota_data.quota_groups {
                        for group in groups {
                            let g_name = group.display_name.to_lowercase();
                            let is_claude = g_name.contains("claude") || g_name.contains("gpt");
                            let is_gemini = g_name.contains("gemini") || (!is_claude);

                            for bucket in &group.buckets {
                                let b_win = bucket.window.to_lowercase();
                                let b_id = bucket.bucket_id.to_lowercase();
                                let b_disp = bucket.display_name.as_deref().unwrap_or("").to_lowercase();

                                let is_weekly = b_win.contains("week") || b_id.contains("week") || b_disp.contains("week") || b_win.contains("168") || b_id.contains("168") || b_win.contains("7d") || b_id.contains("7d");
                                let is_5h = !is_weekly && (b_win.contains("5h") || b_id.contains("5h") || b_disp.contains("5h") || b_win.contains("5 hour") || b_disp.contains("5 hour") || b_id.contains("5 hour") || b_win.contains("five") || b_id.contains("five") || b_win.contains("18000") || b_id.contains("18000") || b_win.contains("hour") || b_id.contains("hour") || b_disp.contains("hour"));

                                if is_5h || is_weekly {
                                    let group_pct = calculate_safe_percentage(bucket.remaining_fraction);
                                    for model in &mut quota_data.models {
                                        let m_name = model.name.to_lowercase();
                                        let matches_group = if is_gemini && m_name.starts_with("gemini") {
                                            true
                                        } else if is_claude && (m_name.starts_with("claude") || m_name.starts_with("gpt")) {
                                            true
                                        } else {
                                            false
                                        };

                                        if matches_group {
                                            let prev_pct = model.percentage;
                                            let prev_reset = model.reset_time.clone();
                                            model.percentage = model.percentage.min(group_pct);
                                            if !bucket.reset_time.is_empty() {
                                                // If this bucket (e.g. weekly) lowered the displayed percentage,
                                                // sync reset_time to the limiting bucket so weekly % isn't paired with 5h timer.
                                                if group_pct < prev_pct
                                                    || model.percentage == 0
                                                    || prev_reset.is_empty()
                                                {
                                                    if model.percentage == 0 {
                                                        if prev_pct > 0 || prev_reset.is_empty() || (is_weekly && group_pct == 0) {
                                                            model.reset_time = bucket.reset_time.clone();
                                                        }
                                                    } else {
                                                        model.reset_time = bucket.reset_time.clone();
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Register discovered models into global DynamicModelRegistry
                    // MUST run AFTER group buckets (5h and weekly) are applied so proxy model registry receives accurate capped percentages!
                    if let Some(acc_id) = account_id {
                        let mut discovered = Vec::new();
                        for mq in &quota_data.models {
                            let (family, version_rank) =
                                crate::proxy::common::model_registry::ModelFamily::classify(&mq.name);
                            discovered.push(crate::proxy::common::model_registry::DiscoveredModel {
                                id: mq.name.clone(),
                                display_name: mq.display_name.clone(),
                                supports_images: mq.supports_images.unwrap_or(false),
                                supports_thinking: mq.supports_thinking.unwrap_or(false),
                                thinking_budget: mq.thinking_budget,
                                recommended: mq.recommended.unwrap_or(false),
                                max_tokens: mq.max_tokens,
                                max_output_tokens: mq.max_output_tokens,
                                remaining_percentage: mq.percentage,
                                reset_time: mq.reset_time.clone(),
                                family,
                                version_rank,
                            });
                        }
                        crate::proxy::common::model_registry::DynamicModelRegistry::global()
                            .register_account_models(
                                acc_id,
                                discovered,
                                quota_data.model_forwarding_rules.clone(),
                            );
                    }

                    // Ground Truth Tier validation:
                    // If account encounters license error #3501 or region restriction, set tier to "Restricted (License #3501)"
                    if is_restricted_account || subscription_tier.as_deref() == Some("Restricted (License #3501)") {
                        subscription_tier = Some("Restricted (License #3501)".to_string());
                    } else {
                        let has_active_3p = quota_data.models.iter().any(|m| {
                            (m.name.starts_with("claude") || m.name.starts_with("gpt")) && m.percentage > 0
                        });
                        let has_any_3p = quota_data.models.iter().any(|m| {
                            m.name.starts_with("claude") || m.name.starts_with("gpt")
                        });
                        let has_only_flash = !quota_data.models.is_empty() && quota_data.models.iter().all(|m| {
                            !m.name.starts_with("claude") && !m.name.starts_with("gpt") && (m.name.contains("flash") || !m.name.contains("pro"))
                        });

                        if has_active_3p {
                            // If fetchAvailableModels returns active quota for 3p models, account is Pro
                            if subscription_tier.as_deref().unwrap_or("").is_empty()
                                || subscription_tier.as_deref() == Some("Google AI Free")
                                || subscription_tier.as_deref() == Some("Google AI Pro (Trial)")
                            {
                                subscription_tier = Some("Google AI Pro".to_string());
                            }
                        } else if (has_only_flash || !has_any_3p)
                            && !subscription_tier.as_deref().unwrap_or("").starts_with("Google AI Pro")
                            && subscription_tier.as_deref() != Some("Google AI Plus")
                            && subscription_tier.as_deref() != Some("Google AI Ultra")
                        {
                            // Only downgrade to Google AI Free if loadCodeAssist did NOT already confirm Pro/Ultra
                            subscription_tier = Some("Google AI Free".to_string());
                        }
                    }

                    // Set finalized subscription tier
                    quota_data.subscription_tier = subscription_tier.clone();

                    return Ok((quota_data, project_id.clone()));
                }
                Err(e) => {
                    crate::modules::logger::log_warn(&format!(
                        "Quota API request failed at {}: {}",
                        ep_url, e
                    ));
                    last_error = Some(AppError::from(e));
                    if has_next {
                        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    }
                    break; // Break the inner retry loop on network error, continue to next endpoint
                }
            }
        } // End of inner loop
    }

    Err(last_error.unwrap_or_else(|| {
        AppError::Unknown("Quota fetch failed: all endpoints exhausted".to_string())
    }))
}

/// Fetch grouped quota summary (weekly + 5h windows) via retrieveUserQuotaSummary.
///
/// Best-effort: returns `None` on any failure so that the primary 5h quota fetch
/// (fetchAvailableModels) is never blocked by this auxiliary endpoint.
async fn fetch_quota_summary(
    access_token: &str,
    email: &str,
    project_id: Option<&str>,
    account_id: Option<&str>,
) -> Option<Vec<crate::models::quota::QuotaGroup>> {
    let client = create_standard_client(account_id).await;
    let payload = if let Some(pid) = project_id {
        json!({ "project": pid })
    } else {
        json!({})
    };

    for ep_url in QUOTA_SUMMARY_ENDPOINTS.iter() {
        let res = client
            .post(*ep_url)
            .bearer_auth(access_token)
            .header(
                rquest::header::USER_AGENT,
                crate::constants::UPSTREAM_HUB_USER_AGENT.as_str(),
            )
            .headers(get_quota_device_headers(account_id))
            .json(&payload)
            .send()
            .await;

        match res {
            Ok(response) => {
                let status = response.status();
                if !status.is_success() {
                    if status == rquest::StatusCode::FORBIDDEN {
                        let text = response.text().await.unwrap_or_default();
                        if text.contains("VALIDATION_REQUIRED") || text.contains("Verify your account to continue") {
                            let mut extracted_url = None;
                            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&text) {
                                if let Some(details) = parsed.pointer("/error/details").and_then(|d| d.as_array()) {
                                    for detail in details {
                                        if let Some(meta) = detail.get("metadata") {
                                            if let Some(url) = meta.get("validation_url").and_then(|u| u.as_str()) {
                                                extracted_url = Some(url.to_string());
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                            crate::modules::logger::log_warn(&format!(
                                "⚠️ [{}] QuotaSummary API detected VALIDATION_REQUIRED. Marking account as validation_blocked.",
                                email
                            ));
                            if let Some(acc_id) = account_id {
                                let _ = crate::modules::account::set_account_validation_blocked(
                                    acc_id,
                                    true,
                                    Some("Verify your account to continue."),
                                    extracted_url.as_deref(),
                                );
                            }
                        } else {
                            crate::modules::logger::log_warn(&format!(
                                "QuotaSummary API {} returned 403 Forbidden for {}. Recording transient warning; best-effort summary unavailable.",
                                ep_url, email
                            ));
                        }
                        return None;
                    }
                    crate::modules::logger::log_warn(&format!(
                        "QuotaSummary API {} returned {}, trying next endpoint",
                        ep_url, status
                    ));
                    // 4xx (非 429) 通常所有端点行为一致,直接退出避免none谓retry
                    if status.is_client_error() && status != rquest::StatusCode::TOO_MANY_REQUESTS {
                        return None;
                    }
                    continue;
                }

                let summary: QuotaSummaryResponse = match response.json().await {
                    Ok(s) => s,
                    Err(e) => {
                        crate::modules::logger::log_warn(&format!(
                            "QuotaSummary JSON parse failed for {}: {}",
                            email, e
                        ));
                        return None;
                    }
                };

                let groups: Vec<crate::models::quota::QuotaGroup> = summary
                    .groups
                    .into_iter()
                    .map(|g| crate::models::quota::QuotaGroup {
                        display_name: g.display_name.unwrap_or_default(),
                        description: g.description,
                        buckets: g
                            .buckets
                            .into_iter()
                            .map(|b| crate::models::quota::QuotaBucket {
                                bucket_id: b.bucket_id.unwrap_or_default(),
                                window: b.window.unwrap_or_default(),
                                remaining_fraction: b.remaining_fraction.unwrap_or(0.0),
                                reset_time: b.reset_time.unwrap_or_default(),
                                display_name: b.display_name,
                                description: b.description,
                            })
                            .collect(),
                    })
                    .collect();

                tracing::debug!("[{}] QuotaSummary fetched {} groups", email, groups.len());
                return Some(groups);
            }
            Err(e) => {
                crate::modules::logger::log_warn(&format!(
                    "QuotaSummary API request failed at {}: {}",
                    ep_url, e
                ));
                continue;
            }
        }
    }

    None
}

/// Internal fetch quota logic
#[allow(dead_code)]
pub async fn fetch_quota_inner(
    access_token: &str,
    email: &str,
) -> crate::error::AppResult<(QuotaData, Option<String>)> {
    fetch_quota_with_cache(access_token, email, None, None).await
}

/// Batch fetch all account quotas (backup functionality)
#[allow(dead_code)]
pub async fn fetch_all_quotas(
    accounts: Vec<(String, String, String)>,
) -> Vec<(String, crate::error::AppResult<QuotaData>)> {
    let mut results = Vec::new();
    for (id, email, access_token) in accounts {
        let res = fetch_quota(&access_token, &email, Some(&id)).await;
        results.push((email, res.map(|(q, _)| q)));
    }
    results
}

/// Get valid token (auto-refresh if expired)
pub async fn get_valid_token_for_warmup(
    account: &crate::models::account::Account,
) -> Result<(String, String), String> {
    let mut account = account.clone();

    // Check and auto-refresh token
    let new_token =
        crate::modules::oauth::ensure_fresh_token(&account.token, Some(&account.id)).await?;

    // If token changed (meant refreshed), save it without overwriting latest validation/state fields
    if new_token.access_token != account.token.access_token {
        if let Ok(mut latest_account) = crate::modules::account::load_account(&account.id) {
            latest_account.token = new_token;
            if let Err(e) = crate::modules::account::save_account(&latest_account) {
                crate::modules::logger::log_warn(&format!(
                    "[Warmup] Failed to save refreshed token: {}",
                    e
                ));
            } else {
                crate::modules::logger::log_info(&format!(
                    "[Warmup] Successfully refreshed and saved new token for {}",
                    latest_account.email
                ));
            }
        } else {
            account.token = new_token;
            if let Err(e) = crate::modules::account::save_account(&account) {
                crate::modules::logger::log_warn(&format!(
                    "[Warmup] Failed to save refreshed token: {}",
                    e
                ));
            } else {
                crate::modules::logger::log_info(&format!(
                    "[Warmup] Successfully refreshed and saved new token for {}",
                    account.email
                ));
            }
        }
    }

    // Fetch project_id
    let (project_id, _) = fetch_project_id(
        &account.token.access_token,
        &account.email,
        Some(&account.id),
    )
    .await;
    let final_pid = project_id.unwrap_or_else(|| "bamboo-precept-lgxtn".to_string());

    Ok((account.token.access_token, final_pid))
}

/// Send warmup request via proxy internal API
/// Read the actual running server port from bridge_info.json.
/// The server writes this file after successfully binding a port,
/// which may differ from config.proxy.port if the configured port was occupied.
fn get_actual_server_port() -> u16 {
    if let Ok(data_dir) = crate::modules::account::get_data_dir() {
        let bridge_path = data_dir.join("bridge_info.json");
        if let Ok(content) = std::fs::read_to_string(&bridge_path) {
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&content) {
                if let Some(port) = json.get("port").and_then(|v| v.as_u64()) {
                    return port as u16;
                }
            }
        }
    }
    // Fallback to config, then hardcoded default
    config::load_app_config()
        .map(|c| c.proxy.port)
        .unwrap_or(8045)
}

pub async fn warmup_model_directly(
    access_token: &str,
    model_name: &str,
    project_id: &str,
    email: &str,
    percentage: i32,
    _account_id: Option<&str>,
) -> bool {
    // Get the actual running port from bridge_info.json (written by the server
    // after successful bind, which may differ from config if port fallback occurred).
    // Fall back to config.proxy.port, then to 8045 as last resort.
    let port = get_actual_server_port();

    let warmup_url = format!("http://127.0.0.1:{}/internal/warmup", port);
    let body = json!({
        "email": email,
        "model": model_name,
        "access_token": access_token,
        "project_id": project_id
    });

    // Use a no-proxy client for local loopback requests
    // This prevents Docker environments from routing localhost through external proxies
    let client = rquest::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .no_proxy()
        .build()
        .unwrap_or_else(|_| rquest::Client::new());
    let resp = client
        .post(&warmup_url)
        .header("Content-Type", "application/json")
        .json(&body)
        .send()
        .await;

    match resp {
        Ok(response) => {
            let status = response.status();
            if status.is_success() {
                crate::modules::logger::log_info(&format!(
                    "[Warmup] ✓ Triggered {} for {} (was {}%)",
                    model_name, email, percentage
                ));
                true
            } else {
                let text = response.text().await.unwrap_or_default();
                crate::modules::logger::log_warn(&format!(
                    "[Warmup] ✗ {} for {} (was {}%): HTTP {} - {}",
                    model_name, email, percentage, status, text
                ));
                false
            }
        }
        Err(e) => {
            crate::modules::logger::log_warn(&format!(
                "[Warmup] ✗ {} for {} (was {}%): {}",
                model_name, email, percentage, e
            ));
            false
        }
    }
}

/// Rank Flash models dynamically by version (higher is newer) and prioritize '-high' tier
fn get_flash_rank(lower: &str) -> i32 {
    let mut version_score = 1000;

    // Detect known and emerging Gemini Flash versions
    if lower.contains("3.8") {
        version_score = 3800;
    } else if lower.contains("3.7") {
        version_score = 3700;
    } else if lower.contains("3.5") {
        version_score = 3500;
    } else if lower.contains("3.1") {
        version_score = 3100;
    } else if lower.contains("gemini-3") || lower.contains("3-flash") {
        version_score = 3000;
    } else if lower.contains("2.5") {
        version_score = 2500;
    } else if lower.contains("2.0") || lower.contains("2-flash") {
        version_score = 2000;
    } else if lower.contains("1.5") {
        version_score = 1500;
    }

    // Dynamic forward-compatible inspection for future versions (e.g. 3.9, 4.0, 4.5, 5.0)
    for major in (4..=9).rev() {
        let pattern = format!("{}.", major);
        if lower.contains(&pattern) {
            version_score = major * 1000;
            break;
        }
    }

    // Tier preference: Prioritize '-high' tier to guarantee sufficient quota deduction for locking 5h rolling countdown
    let tier_modifier = if lower.contains("high") {
        50 // Highest priority: e.g. gemini-3.8-flash-high
    } else if !lower.contains("low") && !lower.contains("tiered") {
        20 // Standard Flash model without low/tiered suffix
    } else if lower.contains("low") {
        -20 // Low tier
    } else if lower.contains("tiered") {
        -40 // Tiered / zero-quota impact tier
    } else {
        0
    };

    version_score + tier_modifier
}

/// Rank Claude models (higher is newer)
fn get_claude_rank(lower: &str) -> i32 {
    if lower.contains("4-6") || lower.contains("4.6") { 460 }
    else if lower.contains("4") { 400 }
    else if lower.contains("3-7") || lower.contains("3.7") { 370 }
    else if lower.contains("3-5") || lower.contains("3.5") { 350 }
    else if lower.contains("3-sonnet") { 300 }
    else if lower.contains("3-opus") { 290 }
    else if lower.contains("3-haiku") { 280 }
    else { 100 }
}

/// Dynamically resolve the best available model for warmup directly from the account's models.
/// This prevents hardcoding expiring models and automatically adapts to future Google model generations.
pub fn resolve_warmup_model(quota: &crate::models::QuotaData, is_claude: bool) -> String {
    if is_claude {
        quota.models.iter()
            .filter(|m| m.name.to_lowercase().contains("claude"))
            .max_by_key(|m| get_claude_rank(&m.name.to_lowercase()))
            .map(|m| m.name.clone())
            .unwrap_or_else(|| "claude-sonnet-4-6".to_string())
    } else {
        // Find best Flash model in account
        if let Some(flash) = quota.models.iter()
            .filter(|m| {
                let l = m.name.to_lowercase();
                l.contains("flash") && !l.contains("thinking") && !l.contains("image")
            })
            .max_by_key(|m| get_flash_rank(&m.name.to_lowercase()))
        {
            return flash.name.clone();
        }

        // Fallback: any Gemini model in account
        if let Some(gemini) = quota.models.iter()
            .filter(|m| {
                let l = m.name.to_lowercase();
                l.starts_with("gemini") && !l.contains("thinking") && !l.contains("image")
            })
            .max_by_key(|m| get_flash_rank(&m.name.to_lowercase()))
        {
            return gemini.name.clone();
        }

        "gemini-2.5-flash".to_string()
    }
}

/// Select target models for warmup based on full QuotaData (inspecting 5h and weekly buckets in quota_groups)
pub fn select_target_warmup_models_for_quota(
    quota: &crate::models::QuotaData,
) -> Vec<crate::models::quota::ModelQuota> {
    let mut result = Vec::new();

    if let Some(ref groups) = quota.quota_groups {
        let mut needs_gemini_warmup = false;
        let mut needs_claude_warmup = false;

        for group in groups {
            let g_name = group.display_name.to_lowercase();
            let is_claude = g_name.contains("claude") || g_name.contains("gpt");

            let mut weekly_has_quota = false;
            let mut h5_needs_warmup = false;

            for bucket in &group.buckets {
                let b_win = bucket.window.to_lowercase();
                let b_id = bucket.bucket_id.to_lowercase();
                let is_weekly = b_win.contains("week") || b_id.contains("week");
                let is_5h = !is_weekly && (b_win.contains("5h") || b_id.contains("5h") || b_win.contains("rolling"));

                if is_weekly {
                    if bucket.remaining_fraction > 0.0 {
                        weekly_has_quota = true;
                    }
                } else if is_5h {
                    if bucket.remaining_fraction >= 0.999 {
                        h5_needs_warmup = true;
                    }
                }
            }

            if weekly_has_quota && h5_needs_warmup {
                if is_claude {
                    needs_claude_warmup = true;
                } else {
                    needs_gemini_warmup = true;
                }
            }
        }

        if needs_gemini_warmup {
            let model_name = resolve_warmup_model(quota, false);
            let model_obj = quota.models.iter()
                .find(|m| m.name == model_name)
                .cloned()
                .unwrap_or_else(|| {
                    crate::models::quota::ModelQuota {
                        name: model_name.clone(),
                        percentage: 100,
                        reset_time: String::new(),
                        display_name: Some(model_name),
                        supports_images: None,
                        supports_thinking: None,
                        thinking_budget: None,
                        recommended: None,
                        max_tokens: None,
                        max_output_tokens: None,
                        supported_mime_types: None,
                    }
                });
            result.push(model_obj);
        }

        if needs_claude_warmup {
            let model_name = resolve_warmup_model(quota, true);
            let model_obj = quota.models.iter()
                .find(|m| m.name == model_name)
                .cloned()
                .unwrap_or_else(|| {
                    crate::models::quota::ModelQuota {
                        name: model_name.clone(),
                        percentage: 100,
                        reset_time: String::new(),
                        display_name: Some(model_name),
                        supports_images: None,
                        supports_thinking: None,
                        thinking_budget: None,
                        recommended: None,
                        max_tokens: None,
                        max_output_tokens: None,
                        supported_mime_types: None,
                    }
                });
            result.push(model_obj);
        }

        if !result.is_empty() {
            return result;
        }
    }

    select_target_warmup_models(&quota.models)
}

/// Select models for warmup from model list:
/// 1. The latest active Flash model (Gemini quota bucket)
/// 2. The latest active Claude model (Claude quota bucket, if available)
pub fn select_target_warmup_models(
    models: &[crate::models::quota::ModelQuota],
) -> Vec<crate::models::quota::ModelQuota> {
    let mut best_flash: Option<(i32, crate::models::quota::ModelQuota)> = None;
    let mut best_claude: Option<(i32, crate::models::quota::ModelQuota)> = None;

    for m in models {
        let lower = m.name.to_lowercase();
        // Skip thinking variants and image models for warmup
        if lower.contains("thinking") || lower.contains("image") || lower.contains("imagen") {
            continue;
        }

        // Check for Flash
        if lower.contains("flash") {
            let rank = get_flash_rank(&lower);
            if best_flash.as_ref().map_or(true, |(r, _)| rank > *r) {
                best_flash = Some((rank, m.clone()));
            }
        }
        // Check for Claude
        else if lower.contains("claude") {
            let rank = get_claude_rank(&lower);
            if best_claude.as_ref().map_or(true, |(r, _)| rank > *r) {
                best_claude = Some((rank, m.clone()));
            }
        }
    }

    let mut result = Vec::new();
    if let Some((_, flash)) = best_flash {
        result.push(flash);
    }
    if let Some((_, claude)) = best_claude {
        result.push(claude);
    }
    result
}

/// Smart warmup for all accounts
pub async fn warm_up_all_accounts() -> Result<String, String> {
    let mut retry_count = 0;

    loop {
        let all_accounts = crate::modules::account::list_accounts().unwrap_or_default();
        // [FIX] 过滤掉disabled反代的account
        let target_accounts: Vec<_> = all_accounts
            .into_iter()
            .filter(|a| !a.disabled && !a.proxy_disabled)
            .collect();

        if target_accounts.is_empty() {
            return Ok("No accounts available".to_string());
        }

        crate::modules::logger::log_info(&format!(
            "[Warmup] Screening models for {} accounts...",
            target_accounts.len()
        ));

        let mut warmup_items = Vec::new();
        let mut has_near_ready_models = false;

        // Concurrently fetch quotas (batch size 5)
        let batch_size = 5;
        for batch in target_accounts.chunks(batch_size) {
            let mut handles = Vec::new();
            for account in batch {
                let account = account.clone();
                let handle = tokio::spawn(async move {
                    let (token, pid) = match get_valid_token_for_warmup(&account).await {
                        Ok(t) => t,
                        Err(_) => return None,
                    };
                    let quota = fetch_quota_with_cache(
                        &token,
                        &account.email,
                        Some(&pid),
                        Some(&account.id),
                    )
                    .await
                    .ok();
                    Some((account.id.clone(), account.email.clone(), token, pid, quota))
                });
                handles.push(handle);
            }

            for handle in handles {
                if let Ok(Some((id, email, token, pid, Some((fresh_quota, _))))) = handle.await {
                    // [HARDENED M1] 预热阶段跳过disabledaccount，不主动修改account文件或索引
                    if fresh_quota.is_forbidden {
                        crate::modules::logger::log_warn(&format!(
                            "[Warmup] Account {} has forbidden status, skipping warmup without modifying account state",
                            email
                        ));
                        continue;
                    }
                    let target_models = select_target_warmup_models_for_quota(&fresh_quota);
                    for m in target_models {
                        warmup_items.push((
                            id.clone(),
                            email.clone(),
                            m.name.clone(),
                            token.clone(),
                            pid.clone(),
                            m.percentage,
                        ));
                    }
                    for m in &fresh_quota.models {
                        if m.percentage >= NEAR_READY_THRESHOLD && m.percentage < 100 {
                            has_near_ready_models = true;
                        }
                    }
                }
            }
        }

        if !warmup_items.is_empty() {
            let total_before = warmup_items.len();

            // Filter out models warmed up within 5-hour rolling window (18000s)
            // But if a model is at 100% (or represents a 5h bucket at 100%), manual trigger allows warming it up
            warmup_items.retain(|(_, email, model, _, _, pct)| {
                if *pct >= 100 {
                    return true;
                }
                let history_key = format!("{}:{}:100", email, model);
                !crate::modules::scheduler::check_cooldown(&history_key, 18000)
            });

            if warmup_items.is_empty() {
                let skipped = total_before;
                crate::modules::logger::log_info(&format!(
                    "[Warmup] Returning to frontend: All models in cooldown, skipped {}",
                    skipped
                ));
                return Ok(format!(
                    "All models are in cooldown, skipped {} items",
                    skipped
                ));
            }

            let total = warmup_items.len();
            let skipped = total_before - total;

            if skipped > 0 {
                crate::modules::logger::log_info(&format!(
                    "[Warmup] Skipped {} models in cooldown, preparing to warmup {}",
                    skipped, total
                ));
            }

            crate::modules::logger::log_info(&format!(
                "[Warmup] 🔥 Starting manual warmup for {} models",
                total
            ));

            tokio::spawn(async move {
                let mut success = 0;
                let batch_size = 3;
                let now_ts = chrono::Utc::now().timestamp();

                for (batch_idx, batch) in warmup_items.chunks(batch_size).enumerate() {
                    let mut handles = Vec::new();

                    for (id, email, model, token, pid, pct) in batch.iter() {
                        let id = id.clone();
                        let email = email.clone();
                        let model = model.clone();
                        let token = token.clone();
                        let pid = pid.clone();
                        let pct = *pct;

                        let handle = tokio::spawn(async move {
                            let result =
                                warmup_model_directly(&token, &model, &pid, &email, pct, Some(&id))
                                    .await;
                            (result, email, model)
                        });
                        handles.push(handle);
                    }

                    for handle in handles {
                        match handle.await {
                            Ok((true, email, model)) => {
                                success += 1;
                                let history_key = format!("{}:{}:100", email, model);
                                crate::modules::scheduler::record_warmup_history(
                                    &history_key,
                                    now_ts,
                                );
                            }
                            _ => {}
                        }
                    }

                    if batch_idx < (warmup_items.len() + batch_size - 1) / batch_size - 1 {
                        tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;
                    }
                }

                crate::modules::logger::log_info(&format!(
                    "[Warmup] Warmup task completed: success {}/{}",
                    success, total
                ));
                tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;
                let _ = crate::modules::account::refresh_all_quotas_logic().await;
            });
            crate::modules::logger::log_info(&format!(
                "[Warmup] Returning to frontend: Warmup task triggered for {} models",
                total
            ));
            return Ok(format!("Warmup task triggered for {} models", total));
        }

        if has_near_ready_models && retry_count < MAX_RETRIES {
            retry_count += 1;
            crate::modules::logger::log_info(&format!(
                "[Warmup] Critical recovery model detected, waiting {}s to retry ({}/{})",
                RETRY_DELAY_SECS, retry_count, MAX_RETRIES
            ));
            tokio::time::sleep(tokio::time::Duration::from_secs(RETRY_DELAY_SECS)).await;
            continue;
        }

        return Ok("No models need warmup".to_string());
    }
}

/// Warmup for single account
pub async fn warm_up_account(account_id: &str) -> Result<String, String> {
    let accounts = crate::modules::account::list_accounts().unwrap_or_default();
    let account_owned = accounts
        .iter()
        .find(|a| a.id == account_id)
        .cloned()
        .ok_or_else(|| "Account not found".to_string())?;

    if account_owned.disabled || account_owned.proxy_disabled {
        return Err("Account is disabled".to_string());
    }

    let email = account_owned.email.clone();
    let (token, pid) = get_valid_token_for_warmup(&account_owned).await?;
    let (fresh_quota, _) =
        fetch_quota_with_cache(&token, &email, Some(&pid), Some(&account_owned.id))
            .await
            .map_err(|e| format!("Failed to fetch quota: {}", e))?;

    // [HARDENED M1] 预热阶段仅做被动校验，不可将quota 403 升级为持久化封禁
    if fresh_quota.is_forbidden {
        crate::modules::logger::log_warn(&format!(
            "[Warmup] Account {} has forbidden status, skipping warmup without modifying account state",
            email
        ));
        return Err("Account is forbidden (403), skipping warmup".to_string());
    }

    let target_models = select_target_warmup_models_for_quota(&fresh_quota);
    let mut models_to_warm = Vec::new();
    for m in target_models {
        models_to_warm.push((m.name.clone(), m.percentage));
    }

    // Filter out models warmed up within 5-hour rolling window (18000s)
    // For single account manual warmup, if the model is at 100%, allow warming it up
    models_to_warm.retain(|(name, pct)| {
        if *pct >= 100 {
            return true;
        }
        let history_key = format!("{}:{}:100", email, name);
        !crate::modules::scheduler::check_cooldown(&history_key, 18000)
    });

    if models_to_warm.is_empty() {
        return Ok("All models are in 5-hour cooldown, no warmup needed".to_string());
    }

    let warmed_count = models_to_warm.len();
    let account_id_clone = account_id.to_string();

    for (name, pct) in models_to_warm {
        if warmup_model_directly(&token, &name, &pid, &email, pct, Some(&account_id_clone)).await {
            let history_key = format!("{}:{}:100", email, name);
            let now_ts = chrono::Utc::now().timestamp();
            crate::modules::scheduler::record_warmup_history(&history_key, now_ts);
        }
        tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
    }

    // Brief delay to allow upstream quota provider to propagate token consumption
    tokio::time::sleep(tokio::time::Duration::from_millis(1000)).await;

    if let Ok(mut acc) = crate::modules::account::load_account(&account_id_clone) {
        if let Ok(quota) = crate::modules::account::fetch_quota_with_retry(&mut acc).await {
            let _ = crate::modules::account::update_account_quota(&account_id_clone, quota);
        }
    }

    Ok(format!(
        "Successfully warmed {} model series",
        warmed_count
    ))
}
