mod agent_cli;
mod agent_http;
mod agent_sources;
mod annual_letter;
mod app_paths;
mod backup;
mod baidu_gateway;
mod openlist_baidu;
mod openlist_runtime;
pub mod cloud_sync;
mod env_manager;
mod desktop_lifecycle;
mod dsh_bridge;
mod dsh_injection;
mod dsh_mcp;
mod dsh_observe;
mod dsh_transcript;
mod equipment_profiles;
mod hive_plaza;
mod hive_plaza_cards;
mod hive_plaza_documents;
mod llm;
mod llm_trace;
mod model_registry;
pub(crate) mod model_sync;
mod mcp;
mod mcp_command;
mod mcp_jsonl;
mod mcp_fallback_resolver;
mod mcp_probe_protocol;
mod mcp_probe_connections;
mod mcp_probe_updater;
#[path = "../mcp-launcher/src/installation.rs"]
mod mcp_launcher_installation;
mod mcp_registry;
mod mcp_stdio_relay;
mod mcp_tool_discovery;
mod memory_backend;
mod memory_domain;
mod memory_dreaming;
mod memory_ingest;
mod memory_mcp;
mod memory_refinement;
mod memory_retrieval;
mod memory_evidence;
mod memory_write;
mod network_info;
mod network_proxy;
mod ports;
mod pricing;
mod process_util;
mod provider_catalog;
mod provider_store;
mod skill_marketplace;
mod skill_registry;
mod startup;
mod telemetry_store;
#[cfg(test)]
mod test_http;

// The Windows lib test executable needs Tauri's Common Controls v6 manifest
// for TaskDialogIndirect before the test harness can even start.
#[cfg(all(test, windows, target_env = "msvc"))]
#[link(name = "resource", kind = "static")]
extern "C" {}
mod thinking;
mod updater;
mod vault_remote;
#[cfg(windows)]
mod windows_browser;

use llm::*;
use mcp::*;
use memory_ingest::*;
use memory_mcp::*;
use ports::*;
use skill_registry::*;
use tauri::{Emitter, Manager};
use telemetry_store::*;
use updater::*;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let webview_root = match app_paths::startup_webview_root() {
        Ok(root) => root,
        Err(error) => {
            eprintln!("[HiveDock] {error}");
            #[cfg(windows)]
            {
                use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};
                let text: Vec<u16> = error.encode_utf16().chain(std::iter::once(0)).collect();
                let title: Vec<u16> = "HiveDock\0".encode_utf16().collect();
                // Buffers are nul terminated and live until the modal call returns.
                unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_ICONERROR) };
            }
            return;
        }
    };
    startup::begin();
    let mut context = tauri::generate_context!();
    if webview_root.is_some() {
        // Use the profile selected before the plugins initialize their caches.
        if let Some(main) = context.config_mut().app.windows.iter_mut().find(|window| window.label == "main") {
            main.create = false;
        }
    }
    // Activation must precede schema migration. Otherwise a new database can
    // become newer than the runtime a just-started MCP client is still using.
    if let Err(error) = memory_mcp::server_executable() {
        eprintln!("[memory-mcp] runtime publication failed; existing runtime retained: {error}");
    }
    let telemetry = {
        let _phase = startup::phase("database.initialize");
        telemetry_store::TelemetryStore::new().expect("initialize telemetry store")
    };
    match memory_mcp::retire_incompatible_memory_processes() {
        Ok(pids) if !pids.is_empty() => eprintln!("[memory-mcp] retired incompatible sessions: {pids:?}"),
        Ok(_) => {}
        Err(error) => eprintln!("[memory-mcp] stale session check failed: {error}"),
    }
    tauri::Builder::default()
        .manage(startup::parse_options(std::env::args()))
        .manage(desktop_lifecycle::DesktopLifecycle::default())
        .manage(memory_ingest::IngestStore::new())
        .manage(telemetry)
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_http::init())
        .plugin(tauri_plugin_dialog::init())
        .on_window_event(desktop_lifecycle::on_window_event)
        .setup(move |_app| {
            let _phase = startup::phase("native.setup");
            if let Some((main, path)) = _app.config().app.windows.iter()
                .find(|window| window.label == "main").zip(webview_root)
            {
                tauri::WebviewWindowBuilder::from_config(_app, main)?
                    .data_directory(path)
                    .build()?;
            }
            desktop_lifecycle::setup(_app.handle());
            // Local memory context, capture hooks and usage telemetry share port 9420.
            let store = agent_http::init_store();
            tauri::async_runtime::spawn(async move {
                agent_http::start_agent_http_server(agent_http::AGENT_HTTP_PORT, store).await;
            });

            let ingest = _app.state::<memory_ingest::IngestStore>().inner().clone();
            memory_ingest::init_ingest(ingest.clone());
            let telemetry = _app
                .state::<telemetry_store::TelemetryStore>()
                .inner()
                .clone();
            telemetry_store::init_shared(telemetry);
            // Probe maintenance waits for frontend readiness inside its scheduler.
            mcp_probe_updater::start(_app.handle().clone());
            // The frontend acknowledges a painted shell. Heavy maintenance
            // waits for that acknowledgement (with a bounded tray-mode fallback).
            let startup_handle = _app.handle().clone();
            tauri::async_runtime::spawn(async move {
                startup::wait_for_frontend_ready().await;
                tokio::time::sleep(startup::MAINTENANCE_GRACE).await;
                let local_handle = startup_handle.clone();
                let local = tauri::async_runtime::spawn_blocking(move || {
                    {
                        let _phase = startup::phase("maintenance.skills");
                        if skill_registry::skill_list_impl().is_err() {
                            eprintln!("[startup-perf] phase=maintenance.skills status=failed");
                        }
                    }
                    {
                        let _phase = startup::phase("maintenance.conversations");
                        if memory_ingest::backfill_conversations_impl().is_err() {
                            eprintln!("[startup-perf] phase=maintenance.conversations status=failed");
                        }
                    }
                    let _ = local_handle.emit("telemetry-updated", ());
                    if let Some(store) = telemetry_store::shared_store() {
                        let _phase = startup::phase("maintenance.usage");
                        if store.refresh_transcript_usage().is_err() {
                            eprintln!("[startup-perf] phase=maintenance.usage status=failed");
                        }
                    }
                    // Local results must not wait for an external catalog or
                    // the complete pending-cost backlog before becoming visible.
                    let _ = local_handle.emit("telemetry-updated", ());
                }).await;
                startup::mark_initial_usage_ready();
                if local.is_err() {
                    eprintln!("[startup-perf] phase=maintenance.local status=failed");
                }

                tokio::time::sleep(startup::MAINTENANCE_GRACE).await;
                let catalog = tauri::async_runtime::spawn_blocking(move || {
                    if let Some(store) = telemetry_store::shared_store() {
                        {
                            let _phase = startup::phase("maintenance.catalog");
                            if crate::provider_store::catalog_sync_needed(&store) {
                                let synced = crate::provider_catalog::fetch_models_dev().ok().and_then(|rows| {
                                    store.conn.lock().ok().and_then(|conn| {
                                        crate::provider_catalog::apply_model_catalog_impl(&conn, &rows).ok()
                                    })
                                });
                                if synced.is_some() && store.invalidate_catalog_prices().is_ok() {
                                    crate::provider_store::mark_catalog_synced(&store);
                                }
                            }
                        }
                        let _phase = startup::phase("maintenance.repricing");
                        let _ = store.recalculate_costs(false);
                    }
                    let _ = startup_handle.emit("telemetry-updated", ());
                }).await;
                if catalog.is_err() {
                    eprintln!("[startup-perf] phase=maintenance.catalog_job status=failed");
                }
            });
            let ingest2 = ingest.clone();
            // 静默会话节流巡检
            memory_ingest::start_idle_flusher(ingest2);
            // L2/L3 后台自动重算：有新 L1 证据且到期时重建，注入文档不再
            // 依赖手动进记忆中心点「整理」。
            memory_ingest::start_l2_l3_refresh_scheduler(_app.handle().clone());
            // 用量账本周期性重扫：常开应用也能持续采集新会话的 Token 用量。
            telemetry_store::start_usage_refresh_scheduler(_app.handle().clone());
            // 云端记忆库定时同步（每分钟检查设置，无需重启）
            cloud_sync::start_cloud_sync_scheduler(_app.handle().clone());
            // 向量索引定时增量构建：新整理的记忆无需等检索即可被语义命中。
            memory_backend::start_embedding_auto_build_scheduler(_app.handle().clone());
            // 历史明细低优先后台归档：默认关闭，仅在用户显式开启后按间隔限流执行（从不自动 VACUUM）。
            telemetry_store::history_archive::start_history_archive_scheduler(_app.handle().clone());
            // 自动记忆巩固（Memory Dreaming）：默认关闭，仅在用户开启且满足闲时门控与预算上限时低优先运行。
            memory_dreaming::start_memory_dreaming_scheduler(_app.handle().clone());

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // MCP
            scan_mcp_local,
            // Ports
            list_listening_ports,
            kill_port,
            // LLM config
            list_llm_providers,
            save_llm_provider,
            delete_llm_provider,
            test_llm_provider,
            list_llm_models,
            memory_extraction_config_get,
            memory_extraction_config_set,
            ollama_config_get,
            ollama_config_set,
            test_ollama_connection,
            // Updater
            check_for_update,
            get_app_version,
            open_external_url,
            // Memory engine
            memory_backend::memory_semantic_config_get,
            memory_backend::memory_semantic_config_set,
            memory_backend::memory_semantic_test,
            memory_backend::memory_semantic_embed_texts,
            memory_backend::memory_semantic_index_status,
            memory_backend::memory_semantic_index_build,
            memory_backend::memory_embedding_auto_build_get,
            memory_backend::memory_embedding_auto_build_set,
            memory_domain::memory_domain_config_get,
            memory_domain::memory_domain_config_set,
            memory_domain::memory_domain_config_test,
            memory_domain::memory_domain_list,
            memory_domain::memory_domain_upsert,
            memory_domain::memory_domain_delete,
            memory_domain::memory_domain_links_map,
            memory_domain::memory_domain_classify_batch,
            memory_domain::memory_domain_classification_status,
            memory_domain::memory_domain_classify_snapshot_ids,
            memory_refinement::memory_refinement_start,
            memory_refinement::memory_refinement_list,
            memory_refinement::memory_refinement_forget,
            memory_refinement::memory_refinement_history_snapshot,
            memory_refinement::memory_refinement_clear,
            memory_refinement::memory_refinement_get,
            memory_refinement::memory_refinement_resume,
            memory_refinement::memory_refinement_cancel,
            memory_refinement::memory_refinement_apply,
            memory_refinement::memory_refinement_suggest,
            memory_refinement::memory_refinement_skip,
            memory_refinement::memory_refinement_delete,
            memory_refinement::memory_refinement_undo,
            memory_dreaming::memory_dreaming_config_get,
            memory_dreaming::memory_dreaming_config_set,
            memory_dreaming::memory_dreaming_run_now,
            memory_dreaming::memory_dreaming_failures,
            memory_dreaming::memory_dreaming_cancel,
            memory_dreaming::memory_dreaming_abandon,
            memory_dreaming::memory_dreaming_review_get,
            memory_dreaming::memory_dreaming_review_apply,
            memory_dreaming::memory_dreaming_review_skip,
            memory_dreaming::memory_dreaming_review_undo,
            memory_dreaming::memory_dreaming_reset_feedback,
            memory_dreaming::memory_dreaming_scan_progress,
            memory_dreaming::memory_dreaming_health,
            memory_dreaming::memory_dreaming_pending_count,
            memory_dreaming::memory_dreaming_history,
            memory_dreaming::memory_dreaming_delete,
            memory_dreaming::memory_dreaming_clear,
            memory_dreaming::memory_dreaming_undo,
            annual_letter::memory_annual_letter_overview,
            annual_letter::memory_annual_letter_start,
            annual_letter::memory_annual_letter_cancel,
            annual_letter::memory_annual_letter_delete,
            annual_letter::memory_annual_letter_export_markdown,
            annual_letter::memory_annual_letter_export_png,
            memory_backend::memory_importance_refresh,
            memory_backend::memory_importance_list,
            memory_backend::memory_importance_set_pinned,
            // Memory ingest (hook 自动沉淀)
            memory_hook_install,
            memory_hook_uninstall,
            memory_hook_status,
            memory_ingest_status,
            memory_ingest_set_enabled,
            memory_ingest::memory_ingest_organize_conversations,
            memory_ingest::memory_ingest_organize_session,
            memory_ingest::memory_ingest_cancel_organize,
            memory_ingest::memory_pending_l1_sessions,
            memory_ingest::memory_l1_conversation_detail,
            memory_ingest::memory_import_folder,
            telemetry_store::memory_queries::local_memory_page,
            telemetry_store::memory_queries::local_memory_browse_page,
            telemetry_store::memory_queries::local_memory_browse_stats,
            telemetry_store::memory_queries::local_memory_user_items,
            memory_ingest::local_memory_reset_for_reextraction,
            memory_retrieval::memory_retrieval_search,
            telemetry_store::recall_traces::memory_recall_trace_list,
            telemetry_store::recall_traces::memory_recall_trace_get,
            memory_evidence::memory_evidence_read,
            memory_evidence::memory_evidence_cancel,
            memory_retrieval::benchmark::memory_retrieval_eval_datasets,
            memory_retrieval::benchmark::memory_retrieval_eval_import,
            memory_retrieval::benchmark::memory_retrieval_eval_plan,
            memory_retrieval::benchmark::memory_retrieval_eval_start,
            memory_retrieval::benchmark::memory_retrieval_eval_status,
            memory_retrieval::benchmark::memory_retrieval_eval_cancel,
            memory_retrieval::benchmark::memory_retrieval_eval_report,
            memory_retrieval::benchmark::memory_retrieval_eval_export,
            memory_ingest::local_memory_update,
            memory_ingest::local_memory_delete,
            memory_ingest::local_memory_delete_batch,
            memory_ingest::local_memory_filter_delete_preview,
            memory_ingest::local_memory_delete_by_filter,
            memory_ingest::local_memory_add_user,
            memory_write::mcp_memory_write_policy_get,
            memory_write::mcp_memory_write_policy_set,
            memory_write::mcp_memory_write_queue_list,
            memory_write::mcp_memory_write_queue_resolve,
            memory_write::mcp_memory_undo_write,
            memory_write::mcp_memory_restore_forgotten,
            memory_ingest::memory_layer_document_update,
            memory_ingest::memory_short_term_consolidate,
            memory_ingest::memory_auto_refresh_get,
            memory_ingest::memory_auto_refresh_set,
            memory_ingest::memory_long_term_profile_draft,
            memory_ingest::memory_long_term_profile_publish,
            memory_ingest::memory_long_term_profile_delete_draft,
            memory_ingest::memory_layer_documents,
            // Agent 数据源（跨设备目录覆盖）
            agent_sources::agent_sources_list,
            agent_sources::agent_source_set_override,
            agent_sources::agent_source_set_scan_enabled,
            // Shared memory MCP (Codex / Claude one-click setup)
            memory_mcp_status,
            memory_mcp_runtime_status,
            memory_mcp_install,
            memory_mcp_uninstall,
            claude_desktop_mcp_config_get,
            claude_desktop_mcp_config_set,
            // Usage and event telemetry
            telemetry_summary,
            telemetry_refresh_usage,
            telemetry_live_status,
            telemetry_recent_events,
            telemetry_usage_records,
            telemetry_usage_analytics,
            telemetry_usage_calendar,
            telemetry_store::usage_pricing::telemetry_usage_pricing_get,
            telemetry_store::usage_pricing::telemetry_usage_pricing_set,
            telemetry_store::history_archive::telemetry_history_archive_preview,
            telemetry_store::history_archive::telemetry_history_archive_run,
            telemetry_store::history_archive::telemetry_history_archive_restore,
            telemetry_store::history_archive::telemetry_history_archive_verify,
            telemetry_store::history_archive::telemetry_history_archive_reconcile_orphans,
            telemetry_store::history_archive::telemetry_database_compact,
            telemetry_store::history_archive::scheduler::telemetry_history_archive_schedule_get,
            telemetry_store::history_archive::scheduler::telemetry_history_archive_schedule_set,
            memory_mcp_access_logs,
            telemetry_refresh_mcp_calls,
            telemetry_mcp_stats,
            telemetry_mcp_dashboard,
            telemetry_mcp_failed_calls,
            memory_injection_stats,
            memory_ingest::telemetry_backfill_conversations,
            telemetry_store::telemetry_scan_local_ledger,
            // Shared Skill registry
            skill_scan,
            skill_list,
            skill_read,
            skill_sync_preview,
            skill_sync_apply,
            skill_set_status,
            skill_set_assignment,
            skill_set_status_bulk,
            skill_set_assignment_bulk,
            skill_publish,
            skill_rollback_latest,
            skill_delete,
            skill_uninstall,
            skill_drift_detail,
            skill_published_drift,
            skill_adopt_local,
            skill_sync_apply_one,
            skill_marketplace::skill_marketplace_list,
            skill_marketplace::skill_marketplace_preview,
            skill_marketplace::skill_marketplace_install,
            // 蜂巢广场账号（复用 AI 时刻账号密码登录）
            hive_plaza::hive_plaza_account,
            hive_plaza::hive_plaza_login,
            hive_plaza::hive_plaza_verify,
            hive_plaza::hive_plaza_logout,
            hive_plaza::hive_plaza_set_server,
            hive_plaza::hive_plaza_online_catalog,
            hive_plaza::hive_plaza_online_publish,
            hive_plaza::hive_plaza_online_delete,
            hive_plaza::hive_plaza_online_like,
            hive_plaza::hive_plaza_online_favorite,
            hive_plaza::hive_plaza_online_comments,
            hive_plaza::hive_plaza_online_comment,
            hive_plaza::hive_plaza_online_comment_delete,
            hive_plaza_cards::hive_plaza_card_preview,
            hive_plaza_cards::hive_plaza_card_install,
            hive_plaza_cards::hive_plaza_card_list,
            hive_plaza_cards::hive_plaza_published_list,
            hive_plaza_cards::hive_plaza_card_uninstall,
            hive_plaza_cards::hive_plaza_card_save,
            hive_plaza_cards::hive_plaza_card_split,
            hive_plaza_cards::hive_plaza_install_skill,
            hive_plaza_cards::hive_plaza_skill_import,
            hive_plaza_cards::hive_plaza_card_canonicalize,
            hive_plaza_cards::hive_plaza_card_export,
            hive_plaza_documents::hive_plaza_document_import,
            // MCP registry (MCP 库)
            mcp_registry::mcp_catalog_list,
            mcp_registry::mcp_catalog_migration_report,
            mcp_registry::mcp_catalog_upsert,
            mcp_registry::mcp_catalog_import,
            mcp_registry::mcp_catalog_delete,
            mcp_registry::mcp_equip,
            mcp_registry::mcp_unequip,
            mcp_registry::mcp_status_all,
            mcp_registry::mcp_observation_status_all,
            mcp_registry::mcp_observation_set,
            dsh_bridge::dsh_bridge_status,
            dsh_bridge::dsh_bridge_set,
            dsh_bridge::dsh_bridge_features,
            mcp_registry::mcp_import_from_agents,
            mcp_registry::mcp_configuration_compare,
            mcp_registry::mcp_configuration_resolve,
            equipment_profiles::equipment_profile_list,
            equipment_profiles::equipment_profile_save,
            equipment_profiles::equipment_profile_delete,
            equipment_profiles::equipment_profile_preview,
            equipment_profiles::equipment_profile_apply,
            equipment_profiles::equipment_profile_logs,
            // MCP tool discovery (工具发现)
            mcp_tool_discovery::mcp_discover_tools,
            // Backup & restore
            backup::config_export,
            backup::config_import,
            // Cloud Memory Vault
            baidu_gateway::cloud_vault_baidu_setup,
            baidu_gateway::cloud_vault_baidu_deploy,
            cloud_sync::cloud_vault_get_settings,
            cloud_sync::cloud_vault_get_mobile_credentials,
            cloud_sync::cloud_vault_save_settings,
            cloud_sync::cloud_vault_test_connection,
            cloud_sync::cloud_vault_probe,
            cloud_sync::cloud_vault_sync,
            cloud_sync::cloud_vault_pull,
            cloud_sync::cloud_vault_status,
            cloud_sync::cloud_vault_list_conflicts,
            cloud_sync::cloud_vault_resolve_conflict,
            // Network manager (网卡 / IP / 实时网速)
            network_info::network_interfaces,
            network_info::network_throughput,
            network_info::network_public_ip,
            network_info::network_speed_test,
            // Network proxy (出站代理：直连 / 系统代理 / 自定义)
            network_proxy::network_proxy_get,
            network_proxy::network_proxy_set,
            network_proxy::network_proxy_test,
            // Env manager (系统环境变量)
            env_manager::env_vars_list,
            env_manager::env_var_set,
            env_manager::env_var_delete,
            startup::get_startup_options,
            startup::startup_frontend_ready,
            desktop_lifecycle::desktop_preferences_get,
            desktop_lifecycle::desktop_preferences_set,
            desktop_lifecycle::desktop_close_resolve,
            desktop_lifecycle::desktop_close_cancel,
        ])
        .build(context)
        .expect("error while building tauri application")
        .run(|_app, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                // Hiding the window keeps collection and schedulers alive.
                // Every real exit (including tray Quit) stops only owned children.
                openlist_runtime::stop();
            }
        });
}

/// Separate from the Tauri desktop runtime so the same installed executable
/// can act as a stdio MCP server for Codex and Claude.
pub fn run_memory_mcp_stdio() -> Result<(), String> {
    memory_mcp::run_stdio()
}

/// Standalone transport relay used by an Agent's existing stdio MCP entry.
pub fn run_mcp_stdio_relay(assignment_id: &str) -> Result<(), String> {
    mcp_stdio_relay::run_stdio(assignment_id)
}

/// Content-free compatibility information used before publishing a relay.
pub fn mcp_probe_info_json(build_sequence: &str) -> Result<String, String> {
    let info = mcp_probe_protocol::ProbeInfo {
        schema: mcp_probe_protocol::PROBE_SCHEMA,
        launcher_abi: mcp_probe_protocol::LAUNCHER_ABI,
        generation_resolution: 1,
        version: env!("CARGO_PKG_VERSION").into(),
        build_sequence: build_sequence.parse().map_err(|_| "probe_build_sequence_invalid")?,
    };
    if !info.compatible() { return Err("probe_build_metadata_missing".into()); }
    serde_json::to_string(&info).map_err(|_| "probe_info_serialization_failed".into())
}
