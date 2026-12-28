// Antigravity Shield — AI Proxy & Fleet Management Engine
// Repository: https://github.com/antigravity-hub/Antigravity-Shield

use crate::proxy::server::AppState;
use axum::{
    extract::{Request, State},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
};

/// Returns true only for AI proxy inference endpoints that should return 503
/// when the proxy engine is paused. Admin APIs, health checks, and static
/// Web Dashboard / SPA routes remain accessible so users can manage the proxy
/// from a browser without WebKitGTK.
pub(crate) fn is_proxy_inference_path(path: &str) -> bool {
    path == "/v1"
        || path.starts_with("/v1/")
        || path == "/v1beta"
        || path.starts_with("/v1beta/")
        || path == "/responses"
        || path.starts_with("/responses/")
        || path == "/mcp"
        || path.starts_with("/mcp/")
}

pub async fn service_status_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();

    // Only gate AI proxy inference routes on `is_running`.
    // Web Dashboard static assets, SPA routes, `/`, `/health`, `/api/*`,
    // `/internal/*`, `/toolkit/*`, and `/auth/callback` always stay reachable.
    if !is_proxy_inference_path(path) {
        return next.run(request).await;
    }

    let running = {
        let r = state.is_running.read().await;
        *r
    };

    if !running {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "Proxy service is currently disabled".to_string(),
        )
            .into_response();
    }

    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::is_proxy_inference_path;

    #[test]
    fn allows_web_ui_and_admin_routes_when_disabled() {
        for path in [
            "/",
            "/index.html",
            "/assets/index-abc123.js",
            "/assets/style.css",
            "/favicon.svg",
            "/accounts",
            "/proxy",
            "/settings",
            "/health",
            "/healthz",
            "/api/health",
            "/api/proxy/start",
            "/api/accounts",
            "/toolkit/status",
            "/internal/warmup",
            "/auth/callback",
            "/mobile-view",
            "/v10/not-proxy",
            "/responses-page",
        ] {
            assert!(
                !is_proxy_inference_path(path),
                "expected {path} to remain accessible when proxy is disabled"
            );
        }
    }

    #[test]
    fn blocks_proxy_inference_routes_when_disabled() {
        for path in [
            "/v1",
            "/v1/models",
            "/v1/chat/completions",
            "/v1/messages",
            "/v1/images/generations",
            "/v1/audio/transcriptions",
            "/v1beta",
            "/v1beta/models",
            "/v1beta/models/gemini-2.5-pro:generateContent",
            "/responses",
            "/responses/compact",
            "/mcp",
            "/mcp/web_reader/mcp",
        ] {
            assert!(
                is_proxy_inference_path(path),
                "expected {path} to be gated with 503 when proxy is disabled"
            );
        }
    }
}
