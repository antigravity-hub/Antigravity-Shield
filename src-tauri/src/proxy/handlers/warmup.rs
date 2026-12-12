// Antigravity Shield — AI Proxy & Fleet Management Engine
// Repository: https://github.com/antigravity-hub/Antigravity-Shield

// 预热handle器 - 内部预热 API
//
// 提供 /internal/warmup 端点，支持：
// - 指定account（通过 email）
// - 指定model（不做映射，直接使用原始model名称）
// - 复用代理的所有基础设施（UpstreamClient、TokenManager）

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::{info, warn};

use crate::proxy::mappers::gemini::wrapper::wrap_request;
use crate::proxy::monitor::ProxyRequestLog;
use crate::proxy::server::AppState;

/// 预热request体
#[derive(Debug, Deserialize)]
pub struct WarmupRequest {
    /// account邮箱
    pub email: String,
    /// model名称（原始名称，不做映射）
    pub model: String,
    /// 可选：直接提供 Access Token（用于不在 TokenManager 中的account）
    pub access_token: Option<String>,
    /// 可选：直接提供 Project ID
    pub project_id: Option<String>,
}

/// 预热response
#[derive(Debug, Serialize)]
pub struct WarmupResponse {
    pub success: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Process: 预热request
pub async fn handle_warmup(
    State(state): State<AppState>,
    Json(req): Json<WarmupRequest>,
) -> Response {
    let start_time = std::time::Instant::now();

    info!(
        "[Warmup-API] ========== START: email={}, model={} ==========",
        req.email, req.model
    );

    // ===== 步骤 1: get Token =====
    let (access_token, project_id, account_id) =
        if let (Some(at), Some(pid)) = (&req.access_token, &req.project_id) {
            let resolved_acc_id = crate::modules::account::find_account_id_by_email(&req.email)
                .unwrap_or_default();
            (at.clone(), pid.clone(), resolved_acc_id)
        } else {
            match state.token_manager.get_token_by_email(&req.email).await {
                Ok((at, pid, _, acc_id, _wait_ms)) => (at, pid, acc_id),
                Err(e) => {
                    warn!(
                        "[Warmup-API] Step 1 FAILED: Token error for {}: {}",
                        req.email, e
                    );
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(WarmupResponse {
                            success: false,
                            message: format!("Failed to get token for {}", req.email),
                            error: Some(e),
                        }),
                    )
                        .into_response();
                }
            }
        };

    // ===== 步骤 2: 根据modeltype构建request体 =====
    let is_claude = req.model.to_lowercase().contains("claude");
    let is_image = req.model.to_lowercase().contains("image");

    let body: Value = if is_claude {
        // Claude model：使用 transform_claude_request_in 转换
        let session_id = format!(
            "warmup_{}_{}",
            chrono::Utc::now().timestamp_millis(),
            &uuid::Uuid::new_v4().to_string()[..8]
        );
        let claude_request = crate::proxy::mappers::claude::models::ClaudeRequest {
            model: req.model.clone(),
            messages: vec![crate::proxy::mappers::claude::models::Message {
                role: "user".to_string(),
                content: crate::proxy::mappers::claude::models::MessageContent::String(
                    "Hi".to_string(),
                ),
            }],
            max_tokens: Some(5),
            stream: false,
            system: None,
            temperature: Some(0.0),
            top_p: None,
            top_k: None,
            tools: None,
            metadata: Some(crate::proxy::mappers::claude::models::Metadata {
                user_id: Some(session_id),
            }),
            thinking: None,
            output_config: None,
            size: None,
            quality: None,
        };

        match crate::proxy::mappers::claude::transform_claude_request_in(
            &claude_request,
            &project_id,
            false,
            None,
            "warmup",
            None, // [NEW] No token for warmup
        ) {
            Ok(transformed) => transformed,
            Err(e) => {
                warn!("[Warmup-API] Step 2 FAILED: Claude transform error: {}", e);
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(WarmupResponse {
                        success: false,
                        message: format!("Transform error: {}", e),
                        error: Some(e),
                    }),
                )
                    .into_response();
            }
        }
    } else {
        // Gemini model：使用 wrap_request 并通过model注册表解析有效model名称
        let session_id = format!(
            "warmup_{}_{}",
            chrono::Utc::now().timestamp_millis(),
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let effective_model = crate::proxy::common::model_mapping::map_claude_model_to_gemini(&req.model);

        let base_request = if is_image {
            json!({
                "model": effective_model,
                "contents": [{"role": "user", "parts": [{"text": "Hi"}]}],
                "generationConfig": {
                    "maxOutputTokens": 5,
                    "temperature": 0,
                    "responseModalities": ["TEXT"]
                },
                "session_id": session_id
            })
        } else {
            json!({
                "model": effective_model,
                "contents": [{"role": "user", "parts": [{"text": "Hello"}]}],
                "generationConfig": {
                    "temperature": 0.0,
                    "maxOutputTokens": 16
                },
                "session_id": session_id
            })
        };

        wrap_request(
            &base_request,
            &project_id,
            &effective_model,
            None,
            Some(&session_id),
            None,
        ) // [FIX] Added None for token param
    };

    // ===== 步骤 3: 调用 UpstreamClient (优先流式 streamGenerateContent 仿真官方行为) =====
    let mut result = state
        .upstream
        .call_v1_internal(
            "streamGenerateContent",
            &access_token,
            body.clone(),
            Some("alt=sse"),
            Some(account_id.as_str()),
        )
        .await;

    // [SAFETY INVARIANT] If upstream returns 403 Forbidden / TOS violation, halt immediately without retries
    let is_forbidden = match &result {
        Ok(call_res) => call_res.response.status() == StatusCode::FORBIDDEN,
        Err(_) => false,
    };

    // If 流式未success（网络报错或 HTTP 非 2xx），回退尝试非流式request (403 绝不回退)
    let need_fallback = if is_forbidden {
        tracing::warn!(
            "[Warmup-API] 🛑 Upstream 403 Forbidden detected for {}. Skipping all fallbacks to protect account from automated abuse detection.",
            req.email
        );
        false
    } else {
        match &result {
            Ok(call_res) => !call_res.response.status().is_success(),
            Err(_) => true,
        }
    };

    if need_fallback {
        tracing::info!(
            "[Warmup-API] Stream attempt non-success, attempting generateContent fallback for {}",
            req.model
        );
        let fallback_res = state
            .upstream
            .call_v1_internal(
                "generateContent",
                &access_token,
                body.clone(),
                None,
                Some(account_id.as_str()),
            )
            .await;

        if let Ok(ref fb) = fallback_res {
            if fb.response.status().is_success() {
                result = fallback_res;
            }
        }
    }

    // If 指定model未success且非 403，自动回退到最稳定的 gemini-2.5-flash
    let still_failed = if is_forbidden {
        false
    } else {
        match &result {
            Ok(call_res) => !call_res.response.status().is_success(),
            Err(_) => true,
        }
    };

    if still_failed && !is_claude && !is_image && req.model != "gemini-2.5-flash" {
        tracing::info!(
            "[Warmup-API] Warmup for {} failed, attempting fallback to gemini-2.5-flash",
            req.model
        );
        let fallback_model = "gemini-2.5-flash".to_string();
        let session_id = format!(
            "warmup_{}_{}",
            chrono::Utc::now().timestamp_millis(),
            &uuid::Uuid::new_v4().to_string()[..8]
        );
        let warmup_prompt = "Write a comprehensive and detailed technical analysis of modern distributed systems design.";
        let fallback_base = json!({
            "model": fallback_model,
            "contents": [{"role": "user", "parts": [{"text": warmup_prompt}]}],
            "generationConfig": {
                "temperature": 0.2,
                "maxOutputTokens": 1024
            },
            "session_id": session_id
        });
        let fallback_body = wrap_request(
            &fallback_base,
            &project_id,
            &fallback_model,
            None,
            Some(&session_id),
            None,
        );
        let fallback_res = state
            .upstream
            .call_v1_internal(
                "generateContent",
                &access_token,
                fallback_body,
                None,
                Some(account_id.as_str()),
            )
            .await;
        if let Ok(ref fb) = fallback_res {
            if fb.response.status().is_success() {
                tracing::info!(
                    "[Warmup-API] Fallback to gemini-2.5-flash SUCCEEDED for {}",
                    req.email
                );
                result = fallback_res;
            }
        }
    }

    let duration = start_time.elapsed().as_millis() as u64;

    // ===== 步骤 4: handleresponse并记录流量日志 =====
    match result {
        Ok(call_result) => {
            let response = call_result.response;
            let status = response.status();
            let status_code = status.as_u16();

            // 彻底读取response体，确保上游连接完成并计费
            let resp_bytes = response.bytes().await.unwrap_or_default();

            // 记录预热request到流量日志
            let log = ProxyRequestLog {
                id: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now().timestamp_millis(),
                method: "POST".to_string(),
                url: format!("/internal/warmup -> {}", req.model),
                status: status_code,
                duration,
                model: Some(req.model.clone()),
                mapped_model: Some(req.model.clone()),
                account_email: Some(req.email.clone()),
                client_ip: Some("127.0.0.1".to_string()),
                error: if status.is_success() {
                    None
                } else {
                    Some(format!("HTTP {}", status_code))
                },
                request_body: Some(format!(
                    "{{\"type\": \"warmup\", \"model\": \"{}\"}}",
                    req.model
                )),
                response_body: None,
                input_tokens: Some(0),
                output_tokens: Some(0),
                cached_tokens: None,
                thinking_tokens: None,
                protocol: Some("warmup".to_string()),
                username: None,
            };
            state.monitor.log_request(log).await;

            let mut response = if status.is_success() {
                info!(
                    "[Warmup-API] ========== SUCCESS: {} / {} ({}ms) ==========",
                    req.email, req.model, duration
                );
                (
                    StatusCode::OK,
                    Json(WarmupResponse {
                        success: true,
                        message: format!("Warmup triggered for {}", req.model),
                        error: None,
                    }),
                )
                    .into_response()
            } else {
                let error_text = String::from_utf8_lossy(&resp_bytes).to_string();

                // [FIX] 预热阶段检测到 403 时，仅在核心model（非可选第三方/Claudemodel）被禁止时标记account为 forbidden
                // 免费层account没有 Claude 权限return 403 是正常的，不能将整个谷歌account封禁
                if status_code == 403 {
                    let is_third_party = req.model.to_lowercase().contains("claude")
                        || req.model.to_lowercase().contains("gpt");
                    let error_lower = error_text.to_lowercase();
                    let is_confirmed_tos = error_text.contains("TOS_VIOLATION")
                        || error_lower.contains("terms of service")
                        || error_lower.contains("account suspended")
                        || error_lower.contains("abuse");

                    if is_third_party {
                        warn!(
                            "[Warmup-API] 403 Forbidden on optional model {} for {}, skipping forbidden mark",
                            req.model, req.email
                        );
                    } else if is_confirmed_tos {
                        let resolved_account_id = if !account_id.is_empty() {
                            account_id.clone()
                        } else {
                            // 尝试通过 email 查找account ID
                            crate::modules::account::find_account_id_by_email(&req.email)
                                .unwrap_or_default()
                        };

                        if !resolved_account_id.is_empty() {
                            warn!(
                                "[Warmup-API] Confirmed TOS violation (403) detected for {}, marking account as forbidden",
                                req.email
                            );
                            let _ = crate::modules::account::mark_account_forbidden(
                                &resolved_account_id,
                                &error_text,
                            );
                        } else {
                            warn!(
                                "[Warmup-API] Confirmed TOS violation (403) detected for {} but could not resolve account_id, skipping mark",
                                req.email
                            );
                        }
                    } else {
                        warn!(
                            "[Warmup-API] 403 Forbidden without TOS violation for {} (model {}), NOT marking account forbidden: {}",
                            req.email, req.model, error_text
                        );
                    }
                }

                (
                    StatusCode::from_u16(status_code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                    Json(WarmupResponse {
                        success: false,
                        message: format!("Warmup failed: HTTP {}", status_code),
                        error: Some(error_text),
                    }),
                )
                    .into_response()
            };

            // addresponse头，让监控中间件捕获accountinfo
            if let Ok(email_val) = axum::http::HeaderValue::from_str(&req.email) {
                response.headers_mut().insert("X-Account-Email", email_val);
            }
            if let Ok(model_val) = axum::http::HeaderValue::from_str(&req.model) {
                response.headers_mut().insert("X-Mapped-Model", model_val);
            }

            response
        }
        Err(e) => {
            warn!(
                "[Warmup-API] ========== ERROR: {} / {} - {} ({}ms) ==========",
                req.email, req.model, e, duration
            );

            // 记录failed的预热request到流量日志
            let log = ProxyRequestLog {
                id: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now().timestamp_millis(),
                method: "POST".to_string(),
                url: format!("/internal/warmup -> {}", req.model),
                status: 500,
                duration,
                model: Some(req.model.clone()),
                mapped_model: Some(req.model.clone()),
                account_email: Some(req.email.clone()),
                client_ip: Some("127.0.0.1".to_string()),
                error: Some(e.clone()),
                request_body: Some(format!(
                    "{{\"type\": \"warmup\", \"model\": \"{}\"}}",
                    req.model
                )),
                response_body: Some(e.clone()),
                input_tokens: None,
                output_tokens: None,
                cached_tokens: None,
                thinking_tokens: None,
                protocol: Some("warmup".to_string()),
                username: None,
            };
            state.monitor.log_request(log).await;

            let mut response = (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(WarmupResponse {
                    success: false,
                    message: "Warmup request failed".to_string(),
                    error: Some(e),
                }),
            )
                .into_response();

            // 即使failed也addresponse头，以便监控
            if let Ok(email_val) = axum::http::HeaderValue::from_str(&req.email) {
                response.headers_mut().insert("X-Account-Email", email_val);
            }
            if let Ok(model_val) = axum::http::HeaderValue::from_str(&req.model) {
                response.headers_mut().insert("X-Mapped-Model", model_val);
            }

            response
        }
    }
}
