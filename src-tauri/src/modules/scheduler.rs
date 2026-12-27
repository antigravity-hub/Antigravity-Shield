// Antigravity Shield — AI Proxy & Fleet Management Engine
// Repository: https://github.com/antigravity-hub/Antigravity-Shield

use crate::models::Account;
use crate::modules::{account, config, logger, quota};
use chrono::{DateTime, Utc};
use once_cell::sync::Lazy;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use tokio::time::{self, Duration};

// Warmup history: key = "email:bucket_or_model:weekly:cycle_id", value = warmup timestamp
static WARMUP_HISTORY: Lazy<Mutex<HashMap<String, i64>>> =
    Lazy::new(|| Mutex::new(load_warmup_history()));

fn get_warmup_history_path() -> Result<PathBuf, String> {
    let data_dir = account::get_data_dir()?;
    Ok(data_dir.join("warmup_history.json"))
}

fn load_warmup_history() -> HashMap<String, i64> {
    match get_warmup_history_path() {
        Ok(path) if path.exists() => match std::fs::read_to_string(&path) {
            Ok(content) => serde_json::from_str(&content).unwrap_or_default(),
            Err(_) => HashMap::new(),
        },
        _ => HashMap::new(),
    }
}

fn save_warmup_history(history: &HashMap<String, i64>) {
    if let Ok(path) = get_warmup_history_path() {
        if let Ok(content) = serde_json::to_string_pretty(history) {
            let _ = std::fs::write(&path, content);
        }
    }
}

/// Per-account adaptive polling state so IDE, Platform, and CLI are tracked independently.
#[derive(Debug, Default)]
struct ActivePollState {
    last_refresh: i64,
    last_observed_pct: Option<i32>,
    last_observed_time: i64,
    stagnant_checks: u32,
    estimated_runway_mins: Option<f64>,
}

/// Computes polling interval (seconds) from remaining quota, measured burn runway, and live log activity.
/// Below 30%, avoids fixed spam polling: scales dynamically to ~20% of remaining runway when velocity is known,
/// and backs off calmly when no active token burn is detected in logs.
fn compute_adaptive_poll_interval(
    min_pct: i32,
    estimated_runway_mins: Option<f64>,
    active_chats_count: usize,
    is_heavy_burst: bool,
    has_live_tokens: bool,
    now: i64,
) -> i64 {
    if min_pct <= 0 {
        return 15 + (now.rem_euclid(6));
    }

    if min_pct <= 5 {
        return if is_heavy_burst {
            20 + (now.rem_euclid(6))
        } else if has_live_tokens {
            30 + (now.rem_euclid(6))
        } else {
            60 + (now.rem_euclid(15))
        };
    }

    let concurrency_factor = (active_chats_count as f64).max(1.0);

    if let Some(runway) = estimated_runway_mins {
        let effective_runway = runway / concurrency_factor;

        if min_pct <= 30 {
            let scaled = (effective_runway * 60.0 * 0.20).round() as i64;
            let base = if has_live_tokens {
                scaled.clamp(25, 240)
            } else {
                scaled.clamp(150, 300)
            };
            return base + (now.rem_euclid(12));
        }

        return if effective_runway < 8.0 || is_heavy_burst {
            120 + (now.rem_euclid(30))
        } else if effective_runway < 18.0 {
            180 + (now.rem_euclid(40))
        } else if effective_runway > 30.0 && !has_live_tokens {
            300 + (now.rem_euclid(60))
        } else {
            210 + (now.rem_euclid(45))
        };
    }

    // No measured burn velocity yet: probe proportionally without spamming.
    if min_pct <= 30 {
        if is_heavy_burst {
            60 + (now.rem_euclid(15))
        } else if has_live_tokens {
            90 + (now.rem_euclid(20))
        } else {
            180 + (now.rem_euclid(30))
        }
    } else if is_heavy_burst {
        150 + (now.rem_euclid(30))
    } else if has_live_tokens {
        240 + (now.rem_euclid(45))
    } else {
        360 + (now.rem_euclid(60))
    }
}

pub fn record_warmup_history(key: &str, timestamp: i64) {
    let history_snapshot = {
        let mut history = WARMUP_HISTORY.lock().unwrap();
        history.insert(key.to_string(), timestamp);
        history.clone()
    };
    save_warmup_history(&history_snapshot);
}

pub fn check_cooldown(key: &str, cooldown_seconds: i64) -> bool {
    let history = WARMUP_HISTORY.lock().unwrap();
    if let Some(&last_ts) = history.get(key) {
        let now = chrono::Utc::now().timestamp();
        now - last_ts < cooldown_seconds
    } else {
        false
    }
}

/// Helper to parse ISO8601 / RFC3339 string to timestamp
fn parse_reset_time_ts(s: &str) -> Option<i64> {
    if s.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.timestamp());
    }
    if let Ok(dt) = DateTime::parse_from_str(s, "%Y/%m/%d %H:%M:%S") {
        return Some(dt.timestamp());
    }
    None
}

/// Google AI Docs URL to scan for latest models
const GOOGLE_AI_MODELS_DOC_URL: &str = "https://ai.google.dev/gemini-api/docs/models";

/// Path to store the scraped latest models catalog
fn get_models_catalog_path() -> Result<PathBuf, String> {
    let data_dir = account::get_data_dir()?;
    Ok(data_dir.join("latest_models_catalog.json"))
}

/// Scrapes https://ai.google.dev/gemini-api/docs/models to automatically discover latest Gemini models
pub async fn sync_latest_models_from_google_ai() {
    logger::log_info("[ModelSync] Scanning https://ai.google.dev/gemini-api/docs/models for latest models...");
    
    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36")
        .timeout(Duration::from_secs(15))
        .build();

    let client = match client {
        Ok(c) => c,
        Err(e) => {
            logger::log_warn(&format!("[ModelSync] Failed to build HTTP client: {}", e));
            return;
        }
    };

    match client.get(GOOGLE_AI_MODELS_DOC_URL).send().await {
        Ok(resp) => {
            if resp.status().is_success() {
                if let Ok(html) = resp.text().await {
                    let mut found_models = std::collections::BTreeSet::new();
                    // Regex match all gemini-X.Y-xxx or gemini-X-xxx identifiers
                    let re = regex::Regex::new(r"gemini-[0-9]+(?:\.[0-9]+)?-[a-z0-9-]+").unwrap();
                    for cap in re.find_iter(&html) {
                        let m = cap.as_str().to_lowercase();
                        // Filter out documentation anchor links / html fragments
                        if !m.ends_with("-models") && !m.ends_with("-stable") && !m.ends_with("-preview") {
                            found_models.insert(m);
                        }
                    }

                    if !found_models.is_empty() {
                        let models_list: Vec<String> = found_models.into_iter().collect();
                        logger::log_info(&format!(
                            "[ModelSync] Successfully discovered {} Gemini models from Google AI docs: {:?}",
                            models_list.len(),
                            models_list
                        ));

                        if let Ok(path) = get_models_catalog_path() {
                            let catalog_obj = serde_json::json!({
                                "last_scanned": Utc::now().timestamp(),
                                "url": GOOGLE_AI_MODELS_DOC_URL,
                                "models": models_list
                            });
                            if let Ok(json_str) = serde_json::to_string_pretty(&catalog_obj) {
                                let _ = std::fs::write(path, json_str);
                            }
                        }
                    }
                }
            } else {
                logger::log_warn(&format!("[ModelSync] HTTP {} fetching Google AI docs", resp.status()));
            }
        }
        Err(e) => {
            logger::log_warn(&format!("[ModelSync] Error fetching Google AI docs: {}", e));
        }
    }
}

/// Start smart weekly scheduler
pub fn start_scheduler(
    app_handle: Option<tauri::AppHandle>,
    proxy_state: crate::commands::proxy::ProxyServiceState,
) {
    // 1. Spawn Google AI 6-hour model scraper loop
    tauri::async_runtime::spawn(async move {
        // Initial scan on startup (delayed by 10s to not block initial GUI launch)
        time::sleep(Duration::from_secs(10)).await;
        sync_latest_models_from_google_ai().await;

        // Recurring scan every 6 hours (6 * 3600 = 21600 seconds)
        loop {
            time::sleep(Duration::from_secs(6 * 3600)).await;
            sync_latest_models_from_google_ai().await;
        }
    });

    // 2. Spawn Weekly Reset Warmup Scheduler
    let app_handle_for_cycle = app_handle.clone();
    let proxy_state_for_cycle = proxy_state.clone();
    tauri::async_runtime::spawn(async move {
        logger::log_info("[Scheduler] Weekly Reset Warmup Scheduler started. Monitoring 7-day quota windows...");

        // Initial scan shortly after startup (15s delay to ensure proxy server is fully bound)
        time::sleep(Duration::from_secs(15)).await;
        run_warmup_cycle(app_handle_for_cycle.clone(), proxy_state_for_cycle.clone()).await;

        // [HARDENED] Scan with randomized jitter to eliminate mechanical bot timing signatures
        loop {
            let jitter_secs = 270 + (chrono::Utc::now().timestamp() as u64 % 90);
            time::sleep(Duration::from_secs(jitter_secs)).await;
            run_warmup_cycle(app_handle_for_cycle.clone(), proxy_state_for_cycle.clone()).await;
        }
    });

    // 3. Spawn Native Periodic Fleet Quota & Sync Daemon (Independent of WebView2 / Tray state)
    let app_handle_for_daemon = app_handle.clone();
    let proxy_state_for_daemon = proxy_state.clone();
    tauri::async_runtime::spawn(async move {
        logger::log_info("[Scheduler] Native Fleet Quota & Sync Daemon started (Independent of WebView2 window state).");

        // Stagger initial check slightly on launch (10s)
        time::sleep(Duration::from_secs(10)).await;

        let mut last_quota_refresh = 0i64;
        let mut last_db_sync = 0i64;
        let mut poll_states: HashMap<String, ActivePollState> = HashMap::new();
        let mut last_auto_switch_times: HashMap<String, i64> = HashMap::new();

        loop {
            // Check every 15 seconds against configured intervals
            time::sleep(Duration::from_secs(15)).await;

            let Ok(cfg) = config::load_app_config() else {
                continue;
            };

            let now = chrono::Utc::now().timestamp();

            // A1. Velocity & Runway-Aware Adaptive Polling across ALL active targets (IDE + Isolated Slots + Platform + CLI)
            // Group targets by account_id so each account is refreshed at most once per interval,
            // while every bound window/slot is evaluated and switched independently.
            if cfg.auto_refresh {
                let mut account_targets: Vec<(String, Vec<String>)> = Vec::new();
                let mut push_target = |id: String, target: String| {
                    if let Some((_, targets)) = account_targets.iter_mut().find(|(existing, _)| existing == &id) {
                        if !targets.iter().any(|t| t == &target) {
                            targets.push(target);
                        }
                    } else {
                        account_targets.push((id, vec![target]));
                    }
                };

                // 1. Live heartbeat from connected regular IDE
                if let Some(live_email) = crate::modules::ide_scanner::get_active_ide_email() {
                    if let Ok(Some(live_acc)) = crate::modules::account::find_account_by_email(&live_email) {
                        push_target(live_acc.id, "ide".to_string());
                    }
                }
                // 2. Include ALL active standard targets simultaneously (IDE + Platform + CLI/agy)
                if let Ok(targets) = crate::modules::account::get_active_target_accounts() {
                    if let Some(id) = targets.ide {
                        push_target(id, "ide".to_string());
                    }
                    if let Some(id) = targets.platform {
                        push_target(id, "platform".to_string());
                    }
                    if let Some(id) = targets.agy {
                        push_target(id, "agy".to_string());
                    }
                }
                // 3. Include ALL currently running isolated IDE slots (slot_1..slot_4)
                let running_ide_slots: Vec<crate::modules::integration::IdeSlotInfo> =
                    crate::modules::integration::get_active_ide_slots()
                        .into_iter()
                        .filter(|s| s.is_running)
                        .collect();
                for slot in &running_ide_slots {
                    if !slot.account_id.is_empty() {
                        push_target(slot.account_id.clone(), slot.slot_id.clone());
                    }
                }
                // 4. Fall back to current account only when no target slot is populated
                drop(push_target);
                if account_targets.is_empty() {
                    if let Ok(Some(curr_id)) = crate::modules::account::get_current_account_id() {
                        let fallback_target = if crate::modules::process::is_antigravity_running(Some("ide")) {
                            "ide"
                        } else if crate::modules::process::is_antigravity_running(Some("platform")) {
                            "platform"
                        } else {
                            "ide"
                        };
                        account_targets.push((curr_id, vec![fallback_target.to_string()]));
                    }
                }

                // Prune stale poll state entries for accounts no longer active
                poll_states.retain(|id, _| account_targets.iter().any(|(mid, _)| mid == id));

                // Snapshot live log telemetry once per scheduler tick
                let live_act = crate::modules::brain_scanner::get_live_activity_snapshot();
                let is_heavy_burst = live_act.active_chats_count >= 2 || live_act.tokens_burned_last_60s >= 10_000;
                let has_live_tokens = (now - live_act.last_activity_timestamp) <= 90;

                // Track all account IDs already occupied by any window/slot (or claimed during this tick)
                let mut busy_account_ids: std::collections::HashSet<String> =
                    account_targets.iter().map(|(id, _)| id.clone()).collect();

                for (acc_id, bound_targets) in account_targets {
                    let monitored_target = bound_targets.join(",");
                    if let Ok(acc) = crate::modules::account::load_account(&acc_id) {
                        if !acc.disabled && !acc.proxy_disabled && !acc.validation_blocked {
                            if let Some(ref q) = acc.quota {
                                if !q.is_forbidden {
                                    let min_pct = q.get_min_remaining_percentage();
                                    let state = poll_states.entry(acc.id.clone()).or_insert_with(|| ActivePollState {
                                        last_refresh: 0,
                                        last_observed_pct: Some(min_pct),
                                        last_observed_time: now,
                                        stagnant_checks: 0,
                                        estimated_runway_mins: None,
                                    });

                                    if has_live_tokens {
                                        state.stagnant_checks = 0;
                                    }

                                    let base_interval = compute_adaptive_poll_interval(
                                        min_pct,
                                        state.estimated_runway_mins,
                                        live_act.active_chats_count,
                                        is_heavy_burst,
                                        has_live_tokens,
                                        now,
                                    );

                                    if base_interval > 0 {
                                        // Stagnation backoff guard: Only back off if no tokens are being burned at all
                                        let effective_interval = if has_live_tokens {
                                            base_interval
                                        } else {
                                            match state.stagnant_checks {
                                                0 => base_interval,
                                                1 => base_interval.max(90) + (now % 15),
                                                2 => base_interval.max(150) + (now % 20),
                                                _ => base_interval.max(210) + (now % 30),
                                            }
                                        };

                                        if effective_interval > 0 && now - state.last_refresh >= effective_interval {
                                            let runway_str = state.estimated_runway_mins
                                                .map(|r| format!("{:.1}m runway", r))
                                                .unwrap_or_else(|| "calculating".to_string());

                                            let mode_str = if is_heavy_burst {
                                                format!("🔥 BURST ({} chats, {} tok/60s)", live_act.active_chats_count, live_act.tokens_burned_last_60s)
                                            } else if has_live_tokens {
                                                format!("⚡ ACTIVE ({} tok/60s)", live_act.tokens_burned_last_60s)
                                            } else {
                                                "IDLE".to_string()
                                            };

                                            logger::log_info(&format!(
                                                "[Scheduler] Concurrency-Aware Polling [{}] active for {} (Remaining: {}%, Est: {}, Mode: {}, Interval: {}s). Performing refresh...",
                                                monitored_target, acc.email, min_pct, runway_str, mode_str, effective_interval
                                            ));
                                            state.last_refresh = now;
                                            let mut acc_to_refresh = acc;
                                            let _ = crate::commands::internal_refresh_account_quota(
                                                app_handle_for_daemon.as_ref(),
                                                &mut acc_to_refresh,
                                            )
                                            .await;

                                            // Re-evaluate quota & update per-account consumption velocity
                                            if let Ok(refreshed_acc) = crate::modules::account::load_account(&acc_to_refresh.id) {
                                                if let Some(ref new_q) = refreshed_acc.quota {
                                                    let new_min = new_q.get_min_remaining_percentage();
                                                    if let Some(prev) = state.last_observed_pct {
                                                        let elapsed_secs = (now - state.last_observed_time).max(1);
                                                        if new_min < prev && elapsed_secs >= 20 {
                                                            let delta_pct = (prev - new_min) as f64;
                                                            let burn_per_min = delta_pct / (elapsed_secs as f64 / 60.0);
                                                            if burn_per_min > 0.001 {
                                                                let runway = (new_min as f64) / burn_per_min;
                                                                state.estimated_runway_mins = Some(runway);
                                                                logger::log_info(&format!(
                                                                    "[Scheduler] Velocity [{}] for {}: {:.2}%/min ({:.1}% burned in {}s). Estimated runway: {:.1} minutes.",
                                                                    monitored_target, acc_to_refresh.email, burn_per_min, delta_pct, elapsed_secs, runway
                                                                ));
                                                            }
                                                            state.stagnant_checks = 0;
                                                            state.last_observed_time = now;
                                                        } else if new_min == prev {
                                                            if !has_live_tokens {
                                                                state.stagnant_checks = state.stagnant_checks.saturating_add(1);
                                                                if let Some(r) = state.estimated_runway_mins.as_mut() {
                                                                    *r += (elapsed_secs as f64 / 60.0) * 1.5;
                                                                }
                                                            } else {
                                                                state.stagnant_checks = 0;
                                                            }
                                                        } else {
                                                            // Quota increased (window reset)
                                                            state.stagnant_checks = 0;
                                                            state.estimated_runway_mins = None;
                                                            state.last_observed_time = now;
                                                        }
                                                    }
                                                    state.last_observed_pct = Some(new_min);

                                                    // [PREEMPTIVE AUTO-SWITCH] Per-target handover across IDE, isolated slots (slot_1..slot_4), Platform & CLI
                                                    // Trigger auto-switch only on Gemini exhaustion/low quota; never restart on Claude-only depletion.
                                                    if cfg.auto_switch_on_quota {
                                                        let gemini_min = new_q.get_gemini_min_percentage();
                                                        let user_threshold = cfg.auto_switch_threshold_percentage.clamp(1, 90) as i32;
                                                        let is_critical_runway = state.estimated_runway_mins.map_or(false, |r| r > 0.0 && r <= 2.5);
                                                        let is_weekly_exhausted = new_q.is_gemini_exhausted();
                                                        let is_hard_floor = gemini_min <= 2 || is_weekly_exhausted;
                                                        let is_runway_danger = gemini_min <= user_threshold.max(5) && is_critical_runway;
                                                        let is_burst_danger = gemini_min <= 10 && is_heavy_burst;
                                                        let is_threshold_hit = gemini_min <= user_threshold;

                                                        if !is_hard_floor && !is_runway_danger && !is_burst_danger && !is_threshold_hit && new_min <= user_threshold {
                                                            logger::log_warn(&format!(
                                                                "[Scheduler] Non-Gemini (Claude) quota low for [{}] ({} at {}%, Gemini at {}%) — alerting only, skipping auto-switch.",
                                                                monitored_target, refreshed_acc.email, new_min, gemini_min
                                                            ));
                                                        }

                                                        if is_hard_floor || is_runway_danger || is_burst_danger || is_threshold_hit {
                                                            let all_accs = crate::modules::account::list_accounts().ok();
                                                            for target_key in &bound_targets {
                                                                let is_isolated_slot = target_key.starts_with("slot_");
                                                                let target_auto_switch_enabled = if target_key == "ide" || is_isolated_slot {
                                                                    cfg.auto_switch_ide
                                                                } else if target_key == "platform" {
                                                                    cfg.auto_switch_platform
                                                                } else {
                                                                    true
                                                                };
                                                                if !target_auto_switch_enabled {
                                                                    continue;
                                                                }

                                                                let last_target_switch = last_auto_switch_times.get(target_key.as_str()).copied().unwrap_or(0);
                                                                if now - last_target_switch < 60 {
                                                                    continue;
                                                                }

                                                                let Some(ref all_accs_list) = all_accs else {
                                                                    continue;
                                                                };

                                                                let mut candidates: Vec<_> = all_accs_list
                                                                    .iter()
                                                                    .filter(|a| {
                                                                        a.id != refreshed_acc.id
                                                                            && !a.disabled
                                                                            && !a.proxy_disabled
                                                                            && !a.validation_blocked
                                                                            && a.quota.as_ref().map_or(false, |q| {
                                                                                !q.is_forbidden && !q.has_weekly_limit_hit() && !q.is_gemini_exhausted()
                                                                            })
                                                                    })
                                                                    .cloned()
                                                                    .collect();

                                                                // Prioritize candidates NOT currently active on ANY other window/slot (regular IDE, Platform, AGY, or isolated slot_1..slot_4)
                                                                let unshared: Vec<_> = candidates
                                                                    .iter()
                                                                    .filter(|c| !busy_account_ids.contains(&c.id))
                                                                    .cloned()
                                                                    .collect();
                                                                if !unshared.is_empty() {
                                                                    candidates = unshared;
                                                                }

                                                                candidates.sort_by(|a, b| {
                                                                    let a_busy = busy_account_ids.contains(&a.id);
                                                                    let b_busy = busy_account_ids.contains(&b.id);
                                                                    if a_busy != b_busy {
                                                                        return a_busy.cmp(&b_busy);
                                                                    }
                                                                    let pct_b = b.quota.as_ref().map_or(0, |q| q.get_gemini_min_percentage());
                                                                    let pct_a = a.quota.as_ref().map_or(0, |q| q.get_gemini_min_percentage());
                                                                    pct_b.cmp(&pct_a)
                                                                });

                                                                if let Some(best_cand) = candidates.first() {
                                                                    let cand_pct = best_cand.quota.as_ref().map_or(0, |q| q.get_gemini_min_percentage());
                                                                    if cand_pct > gemini_min && cand_pct > 15 {
                                                                        logger::log_info(&format!(
                                                                            "[Scheduler] ⚡ PREEMPTIVE AUTO-SWITCH TRIGGERED [{}]: {} Gemini at {}% (runway: {:.1}m, weekly_exhausted: {}, heavy_burst: {}). Handing over to standby: {} at {}%.",
                                                                            target_key, refreshed_acc.email, gemini_min, state.estimated_runway_mins.unwrap_or(0.0), is_weekly_exhausted, is_heavy_burst, best_cand.email, cand_pct
                                                                        ));
                                                                        last_auto_switch_times.insert(target_key.clone(), now);

                                                                        let switch_res = if is_isolated_slot {
                                                                            crate::modules::integration::switch_ide_slot_account(
                                                                                target_key.clone(),
                                                                                best_cand.id.clone(),
                                                                            )
                                                                            .await
                                                                            .map(|_| ())
                                                                        } else {
                                                                            let sys_manager = match app_handle_for_daemon.as_ref() {
                                                                                Some(app) => crate::modules::integration::SystemManager::Desktop(app.clone()),
                                                                                None => crate::modules::integration::SystemManager::Headless,
                                                                            };
                                                                            let service = crate::modules::account_service::AccountService::new(sys_manager);
                                                                            service.switch_account(&best_cand.id, Some(target_key.as_str())).await
                                                                        };

                                                                        if let Err(e) = switch_res {
                                                                            logger::log_error(&format!("[Scheduler] Preemptive auto-switch [{}] failed: {}", target_key, e));
                                                                        } else {
                                                                            busy_account_ids.insert(best_cand.id.clone());

                                                                            if let Some(ref app) = app_handle_for_daemon {
                                                                                crate::modules::tray::update_tray_menus(app);
                                                                            }

                                                                            let inst_lock = proxy_state_for_daemon.instance.read().await;
                                                                            if let Some(instance) = inst_lock.as_ref() {
                                                                                let _ = instance.token_manager.reload_account(&best_cand.id).await;
                                                                            }
                                                                            drop(inst_lock);

                                                                            if let Some(ref app) = app_handle_for_daemon {
                                                                                use tauri::Emitter;
                                                                                let _ = app.emit("auto-switch-executed", serde_json::json!({
                                                                                    "target": target_key,
                                                                                    "is_isolated_slot": is_isolated_slot,
                                                                                    "from_id": refreshed_acc.id,
                                                                                    "from_email": refreshed_acc.email,
                                                                                    "from_pct": gemini_min,
                                                                                    "to_id": best_cand.id,
                                                                                    "to_email": best_cand.email,
                                                                                    "to_pct": cand_pct,
                                                                                    "runway_mins": state.estimated_runway_mins.unwrap_or(0.0),
                                                                                    "reason": if is_weekly_exhausted {
                                                                                        "Google Gemini weekly limit reached (0% remaining)".to_string()
                                                                                    } else if is_critical_runway {
                                                                                        format!("Estimated runway exhausted ({:.1} min remaining)", state.estimated_runway_mins.unwrap_or(0.0))
                                                                                    } else if is_burst_danger {
                                                                                        "High-concurrency token burst nearing exhaustion (<10%)".to_string()
                                                                                    } else {
                                                                                        format!("Quota reached critical safety floor ({}%)", gemini_min)
                                                                                    }
                                                                                }));
                                                                            }
                                                                        }
                                                                    } else {
                                                                        logger::log_warn(&format!(
                                                                            "[Scheduler] Preemptive auto-switch desired for [{}] ({}), but best candidate {} only has {}% quota.",
                                                                            target_key, refreshed_acc.email, best_cand.email, cand_pct
                                                                        ));
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }

                                            let instance_lock = proxy_state_for_daemon.instance.read().await;
                                            if let Some(instance) = instance_lock.as_ref() {
                                                let _ = instance.token_manager.reload_account(&acc_to_refresh.id).await;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // A2. Standard Fleet Quota Auto-Refresh
            if cfg.auto_refresh && cfg.refresh_interval > 0 {
                let interval_secs = (cfg.refresh_interval as i64) * 60;
                // Add randomized human jitter (15 to 35 seconds) to eliminate bot timing signatures
                let jitter = 15 + (now % 21);
                let target_interval = interval_secs + jitter;

                if now - last_quota_refresh >= target_interval {
                    logger::log_info(&format!(
                        "[Scheduler] Native daemon executing scheduled quota refresh (interval: {}m + jitter: {}s)...",
                        cfg.refresh_interval, jitter
                    ));
                    last_quota_refresh = now;

                    let _ = crate::commands::refresh_all_quotas_internal(
                        &proxy_state_for_daemon,
                        app_handle_for_daemon.clone(),
                    )
                    .await;
                }
            }

            // B. Account DB Auto-Sync
            if cfg.auto_sync && cfg.sync_interval > 0 {
                let sync_interval_secs = (cfg.sync_interval as i64) * 60;
                if now - last_db_sync >= sync_interval_secs {
                    last_db_sync = now;
                    let _ = crate::commands::sync_account_from_db_internal(
                        app_handle_for_daemon.as_ref(),
                        &proxy_state_for_daemon,
                    )
                    .await;
                }
            }
        }
    });

    // 4. Spawn Active CLI Token Proactive Keep-Alive Daemon
    tauri::async_runtime::spawn(async move {
        logger::log_info("[Scheduler] Active CLI Session Keep-Alive Daemon started.");
        // Delay slightly on startup (12s) to allow proxy and network init
        time::sleep(Duration::from_secs(12)).await;

        loop {
            maintain_active_cli_session().await;
            // Check every 2 minutes (120 seconds)
            time::sleep(Duration::from_secs(120)).await;
        }
    });
}

/// Resolves which account should be proactively refreshed for the shared
/// `gemini:antigravity` keyring slot and `~/.gemini/oauth_creds.json`.
///
/// When Antigravity Platform is bound to an account, Platform owns the shared slot,
/// so we prioritize Platform and avoid hijacking it with a stale/different CLI binding.
fn resolve_shared_keepalive_account_id(
    agy_id: Option<&str>,
    platform_id: Option<&str>,
) -> Option<String> {
    fn norm(id: Option<&str>) -> Option<&str> {
        id.map(str::trim).filter(|s| !s.is_empty())
    }
    match (norm(agy_id), norm(platform_id)) {
        (_, Some(plat_id)) => Some(plat_id.to_string()),
        (Some(cli_id), None) => Some(cli_id.to_string()),
        (None, None) => None,
    }
}

/// Returns `true` when the CLI keep-alive daemon must skip overwriting the shared
/// `gemini:antigravity` keyring / `~/.gemini/oauth_creds.json` and restarting the
/// default hub because Antigravity Platform is actively bound to a different account.
fn should_skip_cli_keyring_sync(target_id: &str, platform_id: Option<&str>) -> bool {
    match platform_id {
        Some(plat_id) => plat_id != target_id,
        None => false,
    }
}

/// Proactively monitors and refreshes the token of the currently active CLI account
/// to ensure the system keyring and credentials files never carry an expired access token.
/// This prevents Antigravity CLI (`agy`) from encountering network timeouts during internal token refreshes.
///
/// Safety invariant: CLI and Antigravity Platform share the `gemini:antigravity` keyring slot
/// and `~/.gemini/antigravity/daemon/hub_*.json`. If Platform is bound to a different account,
/// CLI keep-alive MUST NOT overwrite the shared keyring or send `/Restart` RPC to Platform's hub.
pub async fn maintain_active_cli_session() {
    let active_targets = match crate::modules::account::get_active_target_accounts() {
        Ok(t) => t,
        Err(e) => {
            logger::log_warn(&format!("[Scheduler] CLI Keep-Alive failed to resolve active targets: {}", e));
            return;
        }
    };

    if let (Some(ref cli_id), Some(ref plat_id)) = (&active_targets.agy, &active_targets.platform) {
        if cli_id != plat_id {
            logger::log_info(&format!(
                "[Scheduler] Skipping CLI keep-alive for {} because Antigravity Platform owns the shared keyring on {}.",
                cli_id, plat_id
            ));
        }
    }

    let Some(account_id) = resolve_shared_keepalive_account_id(
        active_targets.agy.as_deref(),
        active_targets.platform.as_deref(),
    ) else {
        return;
    };

    if should_skip_cli_keyring_sync(&account_id, active_targets.platform.as_deref()) {
        logger::log_info(&format!(
            "[Scheduler] Skipping CLI keep-alive shared keyring sync for {} because Antigravity Platform is bound to a different account ({:?}).",
            account_id, active_targets.platform
        ));
        return;
    }

    let mut account = match crate::modules::account::load_account(&account_id) {
        Ok(acc) => acc,
        Err(_) => return,
    };

    if account.validation_blocked {
        return;
    }

    let now = chrono::Utc::now().timestamp();
    // Google tokens expire in 3600s. If within 15 minutes (900s) of expiry or already expired:
    let needs_refresh = account.token.expiry_timestamp <= now + 900;

    if needs_refresh {
        let remaining_secs = account.token.expiry_timestamp - now;
        logger::log_info(&format!(
            "[Scheduler] Active CLI/Platform token for {} expiring soon (validity: {}s). Proactively refreshing...",
            account.email, remaining_secs
        ));

        match crate::modules::oauth::ensure_fresh_token(&account.token, Some(&account.id)).await {
            Ok(fresh_token) => {
                let updated = fresh_token.access_token != account.token.access_token
                    || fresh_token.expiry_timestamp != account.token.expiry_timestamp;

                if updated {
                    account.token = fresh_token;
                    if let Err(e) = crate::modules::account::save_account(&account) {
                        logger::log_warn(&format!(
                            "[Scheduler] Failed to save proactively refreshed account {}: {}",
                            account.email, e
                        ));
                    }

                    // Re-check Platform binding BEFORE writing to the shared keyring or
                    // restarting the shared hub daemon (guards against switch races during await).
                    let latest_platform = crate::modules::account::get_active_target_accounts()
                        .ok()
                        .and_then(|t| t.platform);
                    if should_skip_cli_keyring_sync(&account.id, latest_platform.as_deref()) {
                        logger::log_info(&format!(
                            "[Scheduler] Skipping shared keyring/hub update for {} because Platform switched to {:?} during refresh.",
                            account.email, latest_platform
                        ));
                        return;
                    }

                    // write_to_system_keyring already syncs ~/.gemini/oauth_creds.json for non-isolated targets
                    if let Err(e) = crate::modules::integration::write_to_system_keyring(&account) {
                        logger::log_warn(&format!(
                            "[Scheduler] Failed to sync refreshed token to system keyring for {}: {}",
                            account.email, e
                        ));
                        let _ = crate::modules::integration::write_to_file_credentials(&account);
                    }

                    crate::modules::integration::refresh_ide_daemons();

                    logger::log_info(&format!(
                        "[Scheduler] Proactive token refresh succeeded for {}. Keyring and credentials updated.",
                        account.email
                    ));
                }
            }
            Err(e) => {
                logger::log_warn(&format!(
                    "[Scheduler] Proactive token refresh failed for {}: {}",
                    account.email, e
                ));
            }
        }
    }
}

/// Execute a single check-and-warmup cycle across all accounts
async fn run_warmup_cycle(
    app_handle: Option<tauri::AppHandle>,
    proxy_state: crate::commands::proxy::ProxyServiceState,
) {
    // Load configuration
    let Ok(app_config) = config::load_app_config() else {
        return;
    };

    // Must be enabled by user in Settings
    if !app_config.scheduled_warmup.enabled {
        return;
    }

    let Ok(accounts) = account::list_accounts() else {
        return;
    };

    if accounts.is_empty() {
        return;
    }

    let now_ts = Utc::now().timestamp();
    let mut tasks_to_run = Vec::new();

    for acc in &accounts {
        if acc.disabled || acc.proxy_disabled || acc.validation_blocked {
            continue;
        }
        if acc.quota.as_ref().map_or(false, |q| q.is_forbidden) {
            continue;
        }

        let Ok((token, pid)) = quota::get_valid_token_for_warmup(acc).await else {
            continue;
        };

        let Ok((fresh_quota, _)) = quota::fetch_quota_with_cache(
            &token,
            &acc.email,
            Some(&pid),
            Some(&acc.id),
        )
        .await
        else {
            continue;
        };

        if fresh_quota.is_forbidden {
            continue;
        }

        // Check quota_groups for WEEKLY and 5H buckets
        if let Some(groups) = &fresh_quota.quota_groups {
            for group in groups {
                let g_name = group.display_name.to_lowercase();
                let is_claude = g_name.contains("claude") || g_name.contains("gpt");

                // Check if weekly quota for this group is exhausted (avoids HTTP 429 INSUFFICIENT_G1_CREDITS_BALANCE)
                let weekly_exhausted = group.buckets.iter().any(|b| {
                    let w = b.window.to_lowercase();
                    let id = b.bucket_id.to_lowercase();
                    let desc = b.description.as_deref().unwrap_or("").to_lowercase();
                    ((w.contains("week") || id.contains("week")) && b.remaining_fraction <= 0.001)
                        || desc.contains("hit your weekly limit")
                        || desc.contains("weekly limit does not currently apply")
                });

                for bucket in &group.buckets {
                    let is_weekly = bucket.window.to_lowercase().contains("week")
                        || bucket.bucket_id.to_lowercase().contains("week");
                    let is_5h = bucket.window.to_lowercase().contains("5h")
                        || bucket.bucket_id.to_lowercase().contains("5h")
                        || bucket.window.to_lowercase().contains("rolling");

                    if !is_weekly && !is_5h {
                        continue;
                    }

                    // Guard: Never attempt 5h warmup if weekly quota is depleted (causes HTTP 429)
                    if is_5h && weekly_exhausted {
                        continue;
                    }

                    // If fraction is 1.0 (100% full)
                    if bucket.remaining_fraction >= 0.999 {
                        let (should_warm, history_key) = if is_weekly {
                            if let Some(reset_ts) = parse_reset_time_ts(&bucket.reset_time) {
                                // Weekly: check if reset_time reached (with 1 min buffer)
                                if now_ts >= reset_ts - 60 {
                                    let key = format!(
                                        "{}:{}:weekly:{}",
                                        acc.email, bucket.bucket_id, reset_ts
                                    );
                                    (!check_cooldown(&key, 6 * 86400), key)
                                } else {
                                    (false, String::new())
                                }
                            } else {
                                (false, String::new())
                            }
                        } else {
                            // 5-hour rolling:
                            // Check if rolling countdown is already active
                            let desc = bucket.description.as_deref().unwrap_or("").to_lowercase();
                            let is_actively_rolling = desc.contains("you have used some of your 5-hour limit")
                                || desc.contains("will fully refresh in");

                            // If account is cold/unconsumed, use 600s (10m) retry backoff instead of locking out for 4.5h.
                            // If actively rolling, enforce 4.5h (16200s) cooldown.
                            let cooldown_duration = if is_actively_rolling { 16200 } else { 600 };
                            let key = format!("{}:{}:5h", acc.email, bucket.bucket_id);
                            (!check_cooldown(&key, cooldown_duration), key)
                        };

                        if should_warm && !history_key.is_empty() {
                            let model_to_ping = quota::resolve_warmup_model(&fresh_quota, is_claude);

                            tasks_to_run.push((
                                acc.id.clone(),
                                acc.email.clone(),
                                model_to_ping,
                                token.clone(),
                                pid.clone(),
                                history_key,
                            ));
                        }
                    }
                }
            }
        } else {
            // Fallback to models if quota_groups is not populated
            for model in &fresh_quota.models {
                if model.percentage == 100 {
                    if !app_config
                        .scheduled_warmup
                        .monitored_models
                        .contains(&model.name)
                    {
                        continue;
                    }
                    if let Some(reset_ts) = parse_reset_time_ts(&model.reset_time) {
                        if now_ts >= reset_ts - 60 {
                            let history_key = format!(
                                "{}:{}:weekly:{}",
                                acc.email, model.name, reset_ts
                            );
                            if !check_cooldown(&history_key, 6 * 86400) {
                                tasks_to_run.push((
                                    acc.id.clone(),
                                    acc.email.clone(),
                                    model.name.clone(),
                                    token.clone(),
                                    pid.clone(),
                                    history_key,
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    // Execute warmup tasks
    if !tasks_to_run.is_empty() {
        logger::log_info(&format!(
            "[Scheduler] 🎯 Reached reset threshold for {} account targets. Triggering warmup...",
            tasks_to_run.len()
        ));

        let handle_for_warmup = app_handle.clone();
        let state_for_warmup = proxy_state.clone();

        tokio::spawn(async move {
            let mut any_success = false;
            for (acc_id, email, model, token, pid, history_key) in tasks_to_run {
                logger::log_info(&format!(
                    "[WeeklyWarmup] 🚀 Triggering warmup for {} @ {}",
                    model, email
                ));

                let success = quota::warmup_model_directly(
                    &token,
                    &model,
                    &pid,
                    &email,
                    100,
                    Some(&acc_id),
                )
                .await;

                let now = Utc::now().timestamp();
                // Mandatory cooldown: Enforce cooldown on BOTH success and failure to eliminate runaway error loops
                record_warmup_history(&history_key, now);

                if success {
                    any_success = true;
                    logger::log_info(&format!(
                        "[WeeklyWarmup] ✅ Successfully warmed {} @ {}",
                        model, email
                    ));
                } else {
                    logger::log_warn(&format!(
                        "[WeeklyWarmup] ⚠️ Warmup failed for {} @ {}. Cooldown enforced to protect account from automated abuse flags.",
                        model, email
                    ));
                }
                tokio::time::sleep(tokio::time::Duration::from_millis(3000 + ((now as u64) % 2500))).await;
            }

            if any_success {
                // Refresh UI and quotas
                tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;
                let _ = crate::commands::refresh_all_quotas_internal(
                    &state_for_warmup,
                    handle_for_warmup,
                )
                .await;
            }
        });
    }

    // Regularly clean up history (keep last 30 days)
    {
        let now_ts = Utc::now().timestamp();
        let cutoff = now_ts - 30 * 86400;
        let pruned_snapshot = {
            let mut history = WARMUP_HISTORY.lock().unwrap();
            history.retain(|_, &mut ts| ts > cutoff);
            history.clone()
        };
        save_warmup_history(&pruned_snapshot);
    }
}

/// Trigger immediate smart warmup check for a single account (e.g. on manual trigger / recovered event / after login)
pub async fn trigger_warmup_for_account(account: &Account) {
    if account.disabled || account.proxy_disabled || account.validation_blocked {
        return;
    }

    let Ok((token, pid)) = quota::get_valid_token_for_warmup(account).await else {
        return;
    };

    let Ok((fresh_quota, _)) =
        quota::fetch_quota_with_cache(&token, &account.email, Some(&pid), Some(&account.id)).await
    else {
        return;
    };

    if fresh_quota.is_forbidden {
        return;
    }

    let Ok(app_config) = config::load_app_config() else {
        return;
    };

    if !app_config.scheduled_warmup.enabled {
        return;
    }

    let now_ts = Utc::now().timestamp();
    let mut any_warmed = false;

    if let Some(groups) = &fresh_quota.quota_groups {
        for group in groups {
            let g_name = group.display_name.to_lowercase();
            let is_claude = g_name.contains("claude") || g_name.contains("gpt");

            // Check if weekly quota for this group is exhausted (avoids HTTP 429 INSUFFICIENT_G1_CREDITS_BALANCE)
            let weekly_exhausted = group.buckets.iter().any(|b| {
                let w = b.window.to_lowercase();
                let id = b.bucket_id.to_lowercase();
                let desc = b.description.as_deref().unwrap_or("").to_lowercase();
                ((w.contains("week") || id.contains("week")) && b.remaining_fraction <= 0.001)
                    || desc.contains("hit your weekly limit")
                    || desc.contains("weekly limit does not currently apply")
            });

            for bucket in &group.buckets {
                let is_weekly = bucket.window.to_lowercase().contains("week")
                    || bucket.bucket_id.to_lowercase().contains("week");
                let is_5h = bucket.window.to_lowercase().contains("5h")
                    || bucket.bucket_id.to_lowercase().contains("5h")
                    || bucket.window.to_lowercase().contains("rolling");

                if !is_weekly && !is_5h {
                    continue;
                }

                // Guard: Never attempt 5h warmup if weekly quota is depleted (causes HTTP 429)
                if is_5h && weekly_exhausted {
                    continue;
                }

                // If quota is recovered to 100% (fraction >= 0.999)
                if bucket.remaining_fraction >= 0.999 {
                    let (should_warm, history_key, cycle_type) = if is_weekly {
                        if let Some(reset_ts) = parse_reset_time_ts(&bucket.reset_time) {
                            if now_ts >= reset_ts - 60 {
                                let key = format!(
                                    "{}:{}:weekly:{}",
                                    account.email, bucket.bucket_id, reset_ts
                                );
                                (!check_cooldown(&key, 6 * 86400), key, "weekly")
                            } else {
                                (false, String::new(), "weekly")
                            }
                        } else {
                            (false, String::new(), "weekly")
                        }
                    } else {
                        // 5-hour rolling bucket:
                        let desc = bucket.description.as_deref().unwrap_or("").to_lowercase();
                        let is_actively_rolling = desc.contains("you have used some of your 5-hour limit")
                            || desc.contains("will fully refresh in");
                        let cooldown_duration = if is_actively_rolling { 16200 } else { 600 };
                        let key = format!("{}:{}:5h", account.email, bucket.bucket_id);
                        (!check_cooldown(&key, cooldown_duration), key, "5h")
                    };

                    if should_warm && !history_key.is_empty() {
                        let model_to_ping = quota::resolve_warmup_model(&fresh_quota, is_claude);

                        let success = quota::warmup_model_directly(
                            &token,
                            &model_to_ping,
                            &pid,
                            &account.email,
                            100,
                            Some(&account.id),
                        )
                        .await;

                        // Mandatory cooldown regardless of success/failure
                        record_warmup_history(&history_key, now_ts);

                        if success {
                            any_warmed = true;
                            logger::log_info(&format!(
                                "[AutoWarmup] ✅ Successfully auto-warmed {} ({} cycle) for {}",
                                model_to_ping, cycle_type, account.email
                            ));
                        } else {
                            logger::log_warn(&format!(
                                "[AutoWarmup] ⚠️ AutoWarmup failed for {} @ {}. Cooldown enforced.",
                                model_to_ping, account.email
                            ));
                        }
                    }
                }
            }
        }
    } else {
        // Fallback to models list when quota_groups is not populated
        let target_models = quota::select_target_warmup_models(&fresh_quota.models);
        for m in target_models {
            let history_key = format!("{}:{}:100", account.email, m.name);
            if !check_cooldown(&history_key, 16200) {
                let success = quota::warmup_model_directly(
                    &token,
                    &m.name,
                    &pid,
                    &account.email,
                    100,
                    Some(&account.id),
                )
                .await;

                // Mandatory cooldown regardless of outcome
                record_warmup_history(&history_key, now_ts);

                if success {
                    any_warmed = true;
                    logger::log_info(&format!(
                        "[AutoWarmup] ✅ Successfully auto-warmed {} for {}",
                        m.name, account.email
                    ));
                }
            }
        }
    }

    if any_warmed {
        tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;
        let mut acc_clone = account.clone();
        if let Ok(quota) = crate::modules::account::fetch_quota_with_retry(&mut acc_clone).await {
            let _ = crate::modules::account::update_account_quota(&account.id, quota);
            logger::log_info(&format!(
                "[AutoWarmup] 🔄 Quota refreshed after warmup for {}",
                account.email
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        compute_adaptive_poll_interval, resolve_shared_keepalive_account_id,
        should_skip_cli_keyring_sync,
    };

    #[test]
    fn skips_cli_sync_when_platform_bound_to_different_account() {
        assert!(should_skip_cli_keyring_sync("medpooyesh-id", Some("zivar-id")));
    }

    #[test]
    fn allows_cli_sync_when_platform_matches_cli_account() {
        assert!(!should_skip_cli_keyring_sync("zivar-id", Some("zivar-id")));
    }

    #[test]
    fn allows_cli_sync_when_platform_is_unset() {
        assert!(!should_skip_cli_keyring_sync("medpooyesh-id", None));
    }

    #[test]
    fn skips_on_empty_vs_non_empty_mismatch() {
        assert!(should_skip_cli_keyring_sync("", Some("zivar-id")));
        assert!(should_skip_cli_keyring_sync("medpooyesh-id", Some("")));
    }

    #[test]
    fn prioritizes_platform_over_different_cli_for_shared_keepalive() {
        assert_eq!(
            resolve_shared_keepalive_account_id(Some("medpooyesh-id"), Some("zivar-id")),
            Some("zivar-id".to_string())
        );
    }

    #[test]
    fn uses_cli_when_platform_is_unset_or_blank() {
        assert_eq!(
            resolve_shared_keepalive_account_id(Some("medpooyesh-id"), None),
            Some("medpooyesh-id".to_string())
        );
        assert_eq!(
            resolve_shared_keepalive_account_id(Some("medpooyesh-id"), Some("  ")),
            Some("medpooyesh-id".to_string())
        );
    }

    #[test]
    fn returns_none_when_neither_cli_nor_platform_is_set() {
        assert_eq!(resolve_shared_keepalive_account_id(None, None), None);
        assert_eq!(resolve_shared_keepalive_account_id(Some(""), Some("")), None);
    }

    #[test]
    fn adaptive_poll_below_30_scales_by_runway_not_fixed_spam() {
        // Slow burn: 40m runway at 28% with active tokens -> should stay calm (around 240s, NOT 30s!)
        let slow = compute_adaptive_poll_interval(28, Some(40.0), 1, false, true, 0);
        assert!(slow >= 240, "expected slow burn >= 240s, got {slow}");

        // Medium burn: 10m runway at 28% -> ~20% of 600s = 120s
        let medium = compute_adaptive_poll_interval(28, Some(10.0), 1, false, true, 0);
        assert!(medium >= 120 && medium <= 135, "expected ~120s, got {medium}");

        // Fast burn: 2m runway at 28% with 1 chat -> ~20% of 120s = 24s -> clamped to 25s
        let fast = compute_adaptive_poll_interval(28, Some(2.0), 1, true, true, 0);
        assert!(fast >= 25 && fast <= 40, "expected tight interval ~25s, got {fast}");
    }

    #[test]
    fn adaptive_poll_below_30_backs_off_when_idle() {
        // Idle with no velocity yet -> 180s+
        let idle_unknown = compute_adaptive_poll_interval(25, None, 0, false, false, 0);
        assert!(idle_unknown >= 180, "expected idle >= 180s, got {idle_unknown}");

        // Idle even with short previous runway -> floor is 150s (no spamming!)
        let idle_known = compute_adaptive_poll_interval(25, Some(3.0), 0, false, false, 0);
        assert!(idle_known >= 150, "expected idle known >= 150s, got {idle_known}");
    }

    #[test]
    fn adaptive_poll_above_30_stays_relaxed() {
        let normal = compute_adaptive_poll_interval(65, None, 1, false, true, 0);
        assert!(normal >= 240, "expected relaxed >= 240s, got {normal}");
    }
}
