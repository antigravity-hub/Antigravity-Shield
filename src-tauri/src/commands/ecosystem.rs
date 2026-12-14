// Antigravity Shield — AI Proxy & Fleet Management Engine
// Repository: https://github.com/antigravity-hub/Antigravity-Shield

use crate::modules::ecosystem::{self, McpPingResult, McpServerItem, RuleItem};

// ============================================================================
// AGENT RULES COMMANDS
// ============================================================================

#[tauri::command]
pub async fn list_agent_rules(workspace_path: Option<String>) -> Result<Vec<RuleItem>, String> {
    tokio::task::spawn_blocking(move || ecosystem::scan_agent_rules(workspace_path))
        .await
        .map_err(|e| format!("Rules scanner task failed: {}", e))?
}

#[tauri::command]
pub async fn save_agent_rule(
    rule: RuleItem,
    workspace_path: Option<String>,
) -> Result<RuleItem, String> {
    tokio::task::spawn_blocking(move || ecosystem::save_agent_rule_physical(&rule, workspace_path))
        .await
        .map_err(|e| format!("Save rule task failed: {}", e))?
}

#[tauri::command]
pub async fn toggle_agent_rule(path: String, enabled: bool) -> Result<(), String> {
    tokio::task::spawn_blocking(move || ecosystem::toggle_agent_rule_physical(&path, enabled))
        .await
        .map_err(|e| format!("Toggle rule task failed: {}", e))?
}

#[tauri::command]
pub async fn delete_agent_rule(path: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || ecosystem::delete_agent_rule_physical(&path))
        .await
        .map_err(|e| format!("Delete rule task failed: {}", e))?
}

// ============================================================================
// MCP SERVERS COMMANDS
// ============================================================================

#[tauri::command]
pub async fn list_mcp_servers() -> Result<Vec<McpServerItem>, String> {
    tokio::task::spawn_blocking(ecosystem::scan_mcp_servers)
        .await
        .map_err(|e| format!("MCP scanner task failed: {}", e))?
}

#[tauri::command]
pub async fn save_mcp_server(server: McpServerItem) -> Result<McpServerItem, String> {
    tokio::task::spawn_blocking(move || ecosystem::save_mcp_server_physical(&server))
        .await
        .map_err(|e| format!("Save MCP server task failed: {}", e))?
}

#[tauri::command]
pub async fn toggle_mcp_server(server_id: String, enabled: bool) -> Result<(), String> {
    tokio::task::spawn_blocking(move || ecosystem::toggle_mcp_server_physical(&server_id, enabled))
        .await
        .map_err(|e| format!("Toggle MCP server task failed: {}", e))?
}

#[tauri::command]
pub async fn delete_mcp_server(server_id: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || ecosystem::delete_mcp_server_physical(&server_id))
        .await
        .map_err(|e| format!("Delete MCP server task failed: {}", e))?
}

#[tauri::command]
pub async fn test_mcp_server_connection(server_id: String) -> Result<McpPingResult, String> {
    ecosystem::test_mcp_server_connection(&server_id).await
}
