// Antigravity Shield — AI Proxy & Fleet Management Engine
// Repository: https://github.com/antigravity-hub/Antigravity-Shield

// daemon_main.rs - Standalone Headless CLI AI Gateway Daemon
// Decoupled from graphical desktop subsystems (X11/Wayland) for Linux, ARM64, Termux, VPS, and Docker.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tracing::{info, warn};

const DAEMON_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug)]
struct CliArgs {
    command: String,
    port: Option<u16>,
    bind: Option<String>,
    config_path: Option<PathBuf>,
    import_path: Option<PathBuf>,
    web_dir: Option<PathBuf>,
    lite: bool,
}

#[derive(Debug, serde::Deserialize)]
struct BulkImportAccount {
    email: String,
    refresh_token: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
}

fn parse_cli_args() -> CliArgs {
    let args: Vec<String> = std::env::args().collect();
    let mut command = "start".to_string();
    let mut port = None;
    let mut bind = None;
    let mut config_path = None;
    let mut import_path = None;
    let mut web_dir = None;
    let mut lite = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "start" | "status" | "accounts" | "version" | "help" => {
                command = args[i].clone();
            }
            "import" => {
                command = "import".to_string();
                if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                    import_path = Some(PathBuf::from(&args[i + 1]));
                    i += 1;
                }
            }
            "--import" => {
                command = "import".to_string();
                if i + 1 < args.len() {
                    import_path = Some(PathBuf::from(&args[i + 1]));
                    i += 1;
                }
            }
            "--port" | "-p" => {
                if i + 1 < args.len() {
                    port = args[i + 1].parse::<u16>().ok();
                    i += 1;
                }
            }
            "--bind" | "-b" => {
                if i + 1 < args.len() {
                    bind = Some(args[i + 1].clone());
                    i += 1;
                }
            }
            "--config" | "-c" => {
                if i + 1 < args.len() {
                    config_path = Some(PathBuf::from(&args[i + 1]));
                    i += 1;
                }
            }
            "--web-dir" => {
                if i + 1 < args.len() {
                    web_dir = Some(PathBuf::from(&args[i + 1]));
                    i += 1;
                }
            }
            "--lite" | "--low-power" => {
                lite = true;
            }
            "--version" | "-V" => {
                command = "version".to_string();
            }
            "--help" | "-h" => {
                command = "help".to_string();
            }
            _ => {}
        }
        i += 1;
    }

    CliArgs {
        command,
        port,
        bind,
        config_path,
        import_path,
        web_dir,
        lite,
    }
}

fn print_help() {
    println!(
        r#"
Antigravity Shield Headless AI Gateway Daemon (shield-daemon)
Version {version}

USAGE:
    shield-daemon [COMMAND] [OPTIONS]

COMMANDS:
    start               Start the headless AI gateway proxy server (default)
    status              Check status of local data directory and configured accounts
    accounts            List accounts and their active states
    import <FILE>       Bulk import accounts from JSON backup ({{ email, refresh_token }}[])
    version             Display version information
    help                Show this help message

OPTIONS:
    -p, --port <PORT>       Override listening port (default: from config or 8045)
    -b, --bind <HOST>       Override bind address (default: 127.0.0.1)
    -c, --config <PATH>     Specify custom configuration JSON path
        --web-dir <PATH>    Serve React Web UI static files from PATH (no WebKitGTK needed)
        --import <PATH>     Bulk import accounts from a JSON file
        --lite              Low-power mode (throttles background polling & I/O)
    -V, --version           Print version information
    -h, --help              Print help information
"#,
        version = DAEMON_VERSION
    );
}

fn resolve_web_dist_dir(explicit: Option<&PathBuf>) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        if dir.is_dir() && dir.join("index.html").is_file() {
            return Some(dir.clone());
        }
    }
    if let Ok(env_dir) = std::env::var("ABV_DIST_PATH") {
        let p = PathBuf::from(env_dir);
        if p.is_dir() && p.join("index.html").is_file() {
            return Some(p);
        }
    }
    let mut candidates = vec![
        PathBuf::from("dist"),
        PathBuf::from("/usr/share/antigravity-shield/dist"),
        PathBuf::from("/usr/lib/antigravity-shield/dist"),
    ];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.insert(0, parent.join("dist"));
            candidates.insert(1, parent.join("../share/antigravity-shield/dist"));
        }
    }
    candidates
        .into_iter()
        .find(|p| p.is_dir() && p.join("index.html").is_file())
}

fn parse_import_entries(content: &str) -> Result<Vec<BulkImportAccount>, String> {
    if let Ok(list) = serde_json::from_str::<Vec<BulkImportAccount>>(content) {
        return Ok(list);
    }
    let value: serde_json::Value =
        serde_json::from_str(content).map_err(|e| format!("Invalid JSON: {}", e))?;
    if let Some(arr) = value.get("accounts").and_then(|v| v.as_array()) {
        let mut parsed = Vec::with_capacity(arr.len());
        for item in arr {
            let entry: BulkImportAccount = serde_json::from_value(item.clone())
                .map_err(|e| format!("Invalid account entry: {}", e))?;
            parsed.push(entry);
        }
        return Ok(parsed);
    }
    Err("Expected a JSON array of { email, refresh_token } or an object with an 'accounts' array".to_string())
}

fn run_import(path: &PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| format!("Failed to read import file {}: {}", path.display(), e))?;
    let entries = parse_import_entries(&content)?;
    if entries.is_empty() {
        println!("No accounts found in {}.", path.display());
        return Ok(());
    }

    let mut imported = 0usize;
    let mut skipped = 0usize;
    for entry in entries {
        let email = entry.email.trim().to_string();
        let refresh_token = entry.refresh_token.trim().to_string();
        if email.is_empty() || refresh_token.is_empty() {
            skipped += 1;
            continue;
        }
        let token = antigravity_shield_lib::models::TokenData::new(
            entry.access_token.unwrap_or_default(),
            refresh_token,
            0,
            Some(email.clone()),
            entry.project_id,
            None,
            false,
            None,
        );
        match antigravity_shield_lib::modules::account::upsert_account(
            email.clone(),
            entry.name,
            token,
        ) {
            Ok(_) => {
                imported += 1;
                println!("Imported: {}", email);
            }
            Err(e) => {
                skipped += 1;
                eprintln!("Skipped {}: {}", email, e);
            }
        }
    }

    println!(
        "\nImport complete: {} imported, {} skipped.",
        imported, skipped
    );
    Ok(())
}

fn ensure_data_dirs(data_dir: &PathBuf) -> Result<(), String> {
    std::fs::create_dir_all(data_dir.join("accounts"))
        .map_err(|e| format!("Failed to create accounts directory: {}", e))?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = parse_cli_args();

    if cli.command == "help" {
        print_help();
        return Ok(());
    }

    if cli.command == "version" {
        println!("shield-daemon v{} (headless gateway engine)", DAEMON_VERSION);
        return Ok(());
    }

    if cli.lite {
        antigravity_shield_lib::constants::set_lite_mode(true);
    }

    // Set up headless tracing subscriber (stdout)
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_thread_ids(false)
        .init();

    info!(
        "Starting Antigravity Shield Headless Daemon (v{}{})...",
        DAEMON_VERSION,
        if cli.lite { ", lite mode" } else { "" }
    );

    // Initialize headless data directory & accounts folder cleanly on first run
    let data_dir = antigravity_shield_lib::modules::account::get_data_dir()
        .map_err(|e| format!("Failed to resolve data directory: {}", e))?;
    ensure_data_dirs(&data_dir)?;
    info!("Using data directory: {}", data_dir.display());

    // Initialize SQLite databases so admin endpoints & monitor work cleanly headless
    if let Err(e) = antigravity_shield_lib::modules::token_stats::init_db() {
        warn!("Failed to initialize token stats DB: {}", e);
    }
    if let Err(e) = antigravity_shield_lib::modules::security_db::init_db() {
        warn!("Failed to initialize security DB: {}", e);
    }
    if let Err(e) = antigravity_shield_lib::modules::user_token_db::init_db() {
        warn!("Failed to initialize user token DB: {}", e);
    }

    if cli.command == "import" {
        let Some(path) = cli.import_path else {
            return Err("Missing import file path. Usage: shield-daemon import <accounts.json>".into());
        };
        return run_import(&path);
    }

    // Load configuration
    let mut config = if let Some(ref cfg_path) = cli.config_path {
        let raw = std::fs::read_to_string(cfg_path)
            .map_err(|e| format!("Failed to read config file {}: {}", cfg_path.display(), e))?;
        serde_json::from_str::<antigravity_shield_lib::models::AppConfig>(&raw)
            .map_err(|e| format!("Failed to parse config file {}: {}", cfg_path.display(), e))?
    } else {
        antigravity_shield_lib::modules::config::load_app_config()
            .map_err(|e| format!("Failed to load configuration: {}", e))?
    };

    // Apply CLI overrides
    if let Some(p) = cli.port {
        config.proxy.port = p;
    }
    if let Some(b) = &cli.bind {
        if b == "0.0.0.0" {
            config.proxy.allow_lan_access = true;
        } else if b == "127.0.0.1" {
            config.proxy.allow_lan_access = false;
        }
    }

    if cli.command == "status" || cli.command == "accounts" {
        let profile_hub = Arc::new(antigravity_shield_lib::proxy::TokenManager::new(
            data_dir.clone(),
        ));
        profile_hub.load_accounts().await?;
        let active_profiles = profile_hub.active_profile_count();
        println!("\n=== Antigravity Shield Daemon Status (v{}) ===", DAEMON_VERSION);
        println!("Data Directory: {}", data_dir.display());
        println!("Configured Port: {}", config.proxy.port);
        println!("Active Upstream Profiles: {}", active_profiles);
        if cli.command == "accounts" {
            let accounts = antigravity_shield_lib::modules::account::list_accounts()?;
            if accounts.is_empty() {
                println!("Accounts: (none configured)");
            } else {
                println!("\nConfigured Accounts ({}):", accounts.len());
                for acc in accounts {
                    let state = if acc.disabled { "disabled" } else { "active" };
                    println!("  - {} [{}] ({})", acc.email, state, acc.id);
                }
            }
        }
        println!("==============================================\n");
        return Ok(());
    }

    // Wire static Web UI directory if present (enables full browser UI without WebKitGTK)
    if let Some(dist_dir) = resolve_web_dist_dir(cli.web_dir.as_ref()) {
        std::env::set_var("ABV_DIST_PATH", &dist_dir);
        info!("Web UI static assets detected at {}", dist_dir.display());
    }

    // Initialize headless token manager and integration
    let token_manager = Arc::new(antigravity_shield_lib::proxy::TokenManager::new(
        data_dir.clone(),
    ));
    token_manager.load_accounts().await?;
    let active_profiles = token_manager.active_profile_count();
    info!("Loaded {} upstream profiles into gateway", active_profiles);

    let integration = antigravity_shield_lib::modules::integration::SystemManager::Headless;
    let monitor = Arc::new(antigravity_shield_lib::proxy::monitor::ProxyMonitor::new(
        1000, None,
    ));
    let cloudflared_state =
        Arc::new(antigravity_shield_lib::commands::cloudflared::CloudflaredState::new());

    let host = cli
        .bind
        .clone()
        .unwrap_or_else(|| config.proxy.get_bind_address().to_string());
    let port = config.proxy.port;

    info!("Launching Axum AI Gateway on http://{}:{}...", host, port);

    let (_server, _handle) = antigravity_shield_lib::proxy::AxumServer::start(
        host,
        port,
        token_manager.clone(),
        config.proxy.custom_mapping.clone(),
        config.proxy.request_timeout,
        config.proxy.upstream_proxy.clone(),
        config.proxy.user_agent_override.clone(),
        antigravity_shield_lib::proxy::ProxySecurityConfig::from_proxy_config(&config.proxy),
        config.proxy.zai.clone(),
        monitor,
        config.proxy.experimental.clone(),
        config.proxy.debug_logging.clone(),
        integration,
        cloudflared_state,
        config.proxy.proxy_pool.clone(),
        config.proxy.only_raw_quota_models,
        config.proxy.image_scheduler.clone(),
    )
    .await
    .map_err(|e| format!("Axum server failed to bind: {}", e))?;

    info!("Shield Headless Daemon successfully initialized and listening.");

    // Handle graceful shutdown signals (SIGINT / SIGTERM)
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate())?;
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await?;
    }

    info!("Shutting down Shield Headless Daemon...");
    token_manager.graceful_shutdown(Duration::from_secs(2)).await;
    info!("Shutdown complete.");

    Ok(())
}
