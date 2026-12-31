//! 本机接口 `/api/*`（管理台使用）。写请求要求 `X-Looklook-Client: 1` 且 `Origin` 为本站，
//! 跨站页面既带不上自定义头（需要预检，本服务不响应 CORS），也伪造不了来源。

use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::access::{self, Peer};
use super::session_focus;
use super::{origin_matches, Access, App, CLIENT_HEADER};
use crate::account::VERSION;
use crate::error::LocalError;
use crate::instances::{log_tail, Input};
use crate::settings::Settings;
use crate::ssh_transfer as xfer;
use crate::tools;
use crate::transfer;

type R<T> = Result<T, LocalError>;

pub fn routes(app: App) -> Router<App> {
    Router::new()
        .route("/status", get(status))
        .route("/status/events", get(status_events))
        .route("/metrics/events", get(metrics_events))
        .route("/update/notes", get(update_notes))
        .route("/diag/traffic", get(diag_traffic))
        // 远程打开时顶栏测往返时间（浏览器 → 中转 → 这台电脑）
        .route("/ping", get(|| async { StatusCode::NO_CONTENT }))
        // 轻量健康检查（SQLite 可读写、对话 SSE 落后累计等），不依赖外网也不触发重型采集
        .route("/health", get(health))
        .route("/auth/login", post(login))
        .route("/auth/login/cancel", post(login_cancel))
        .route("/auth/status", get(login_status))
        .route("/auth/logout", post(logout))
        .route("/auth/reconnect", post(reconnect))
        .route("/server", put(set_server))
        .route("/account", get(account))
        .route("/rtc/devices", get(rtc_devices))
        .route("/rtc/local-only", put(put_local_only))
        .route("/rtc/shared", get(shared_list).post(shared_add))
        .route("/rtc/shared/{id}", put(shared_edit).delete(shared_remove))
        .route("/rtc/paths", get(rtc_paths))
        .route("/rtc/direct-only", get(get_direct_only).put(put_direct_only))
        .route("/rtc/net", get(crate::rtc::net::get_net).put(crate::rtc::net::put_net))
        .route("/rtc/net/detect", post(crate::rtc::net::post_detect))
        .route("/platform/{*rest}", get(platform_web).post(platform_web).put(platform_web).patch(platform_web).delete(platform_web))
        // 操作者身份/单写者接管（actor.rs）与云端团队空间同源代理/任务派发（cloud_space.rs）
        .merge(crate::actor::routes())
        .merge(crate::cloud_space::routes())
        .merge(super::ops_api::routes())
        .merge(super::resource_api::routes())
        .merge(super::plugins::api_routes())
        .merge(super::workbenches::api_routes())
        .merge(crate::sdk_bridge::SdkBridge::api_routes())
        // 统一远程指纹浏览器（browser.rs：独立 Facet 管理模式；旧 /browser-binding 路由在 browser::routes() 中明确返回 410 Gone）
        .merge(crate::browser::routes())
        .route("/assistant", get(super::assistant::state))
        .route("/assistant/summary", get(super::assistant::summary))
        .route("/assistant/summary/events", get(summary_events))
        .route("/assistant/enable", post(super::assistant::enable))
        .route("/assistant/settings", axum::routing::put(super::assistant::put_settings))
        .route("/assistant/restart", post(super::assistant::restart))
        .route("/assistant/replies", post(super::assistant::replies::open))
        .route("/assistant/replies/feed", get(super::assistant::replies::feed))
        .route("/assistant/of/{id}", get(super::assistant::of_session))
        .route("/assistant/dispatches/{id}/fix", post(super::assistant::fix))
        .route("/assistant/memory", get(super::assistant::memory))
        .route("/assistant/memory/page", get(super::assistant::memory_page).put(super::assistant::memory_page_put))
        .route("/assistant/memory/page/rename", post(super::assistant::memory_page_rename))
        .route("/assistant/memory/page/delete", post(super::assistant::memory_page_delete))
        .route("/assistant/memory/page/purge", post(super::assistant::memory_purge))
        .route("/assistant/memory/changes/{id}/{action}", post(super::assistant::memory_change))
        .route("/assistant/memory/pending/{id}/{action}", post(super::assistant::memory_pending))
        .route("/assistant/memory/runs/{id}", get(super::assistant::memory_run_get))
        .route("/assistant/memory/runs/{id}/{action}", post(super::assistant::memory_run))
        .route("/assistant/memory-search", post(super::assistant::memory_search_api))
        .route("/assistant/memory-source", get(super::assistant::memory_source))
        .route("/assistant/memory-search/{h}/forget", post(super::assistant::memory_forget_hit))
        .route("/assistant/memory-imported", get(super::assistant::memory_imported))
        .route("/assistant/memory-settings", post(super::assistant::memory_settings))
        .route("/assistant/memory-jobs/{what}", post(super::assistant::memory_job))
        .route("/assistant/memory-export", get(super::assistant::memory_export))
        .route("/assistant/agreements", post(super::assistant::agreement_add_api))
        .route("/assistant/agreements/add", post(super::assistant::agreement_add_api))
        .route("/assistant/agreements/update", axum::routing::put(super::assistant::agreement_update))
        .route("/assistant/agreements/remove", post(super::assistant::agreement_remove))
        .route("/assistant/queue/{dispatch}/start", post(super::assistant::queue_start_now))
        .route("/assistant/queue/{dispatch}", delete(super::assistant::queue_cancel))
        .route("/assistant/waits/remove", post(super::assistant::wait_remove))
        .route("/assistant/watch/{session}", delete(super::assistant::unwatch))
        .route("/assistant/sessions/{session}/level", post(super::assistant::set_session_level))
        .route("/assistant/sessions/{session}/steer", post(super::assistant::steer_session))
        .route("/assistant/lark", get(super::assistant::lark).post(super::assistant::lark_next))
        .route("/instances", get(list_instances).post(create_instance))
        .route("/instances/events", get(instances_events))
        .route("/instances/archived", get(list_archived))
        .route("/instances/{id}/archive", post(archive_instance))
        .route("/instances/{id}/restore", post(restore_instance))
        .route("/instances/idle", get(list_idle).post(stop_idle))
        // 项目的运行按钮（▶，run_actions.rs）
        .route("/run-actions", get(run_actions_list).put(run_actions_save))
        .route("/run-actions/run", post(run_action_run))
        .route("/run-actions/stop", post(run_action_stop))
        .route("/instances/{id}/keep-running", post(keep_running))
        .route("/instances/{id}/opened", post(instance_opened))
        .route("/instances/{id}", get(get_instance).patch(update_instance).delete(delete_instance))
        .route("/instances/{id}/start", post(start_instance))
        // 用这台电脑上装的终端打开会话（native_term.rs，设计稿 §8）
        .route("/native-terminals", get(native_terminals))
        .route("/native-open", post(open_native))
        .route("/instances/{id}/stop", post(stop_instance))
        .route("/instances/{id}/restart", post(restart_instance))
        .route("/instances/{id}/logs", get(instance_logs))
        .route("/instances/{id}/text", get(instance_text))
        .route("/instances/{id}/files", get(instance_files))
        .route("/instances/{id}/uploads", post(create_upload))
        .route("/instances/{id}/download", get(download))
        .route("/instances/{id}/fs", get(instance_fs))
        .route("/instances/{id}/preview", get(preview))
        .route("/instances/{id}/transfer/finish", post(end_transfer))
        .route("/instances/{id}/transfer/cancel", post(end_transfer))
        // 只有上传块放宽请求体上限（一块 8 MiB），其他接口仍是默认的 2 MB
        .route("/uploads/{uid}", put(upload_chunk).layer(DefaultBodyLimit::max(transfer::BODY_LIMIT)).delete(cancel_upload))
        .route("/uploads/{uid}/finish", post(finish_upload))
        .route("/attachments", get(list_attachments).delete(clear_attachments))
        .route("/instances/{id}/attachments/{name}", get(get_attachment).delete(delete_attachment))
        .route("/instances/{id}/git", get(git_status))
        .route("/instances/{id}/git/diff", get(git_diff))
        .route("/instances/{id}/git/show", get(git_show))
        .route("/instances/{id}/checkpoints", get(list_checkpoints))
        .route("/instances/{id}/checkpoints/{cp}/diff", get(checkpoint_diff))
        .route("/instances/{id}/checkpoints/{cp}/restore", post(restore_checkpoint))
        .route("/instances/{id}/checkpoints/base", get(checkpoint_base))
        .route("/instances/{id}/chat", get(super::chat::snapshot))
        .route("/instances/{id}/chat/events", get(super::chat::events))
        .route("/mux", get(super::local_mux::ws))
        .route("/instances/{id}/chat/history", get(super::chat::history))
        .route("/instances/{id}/chat/item", get(super::chat::item))
        .route("/instances/{id}/chat/image", get(super::chat::image))
        .route("/instances/{id}/chat/agent", get(super::chat::agent))
        .route("/instances/{id}/chat/swarm-board", get(super::chat::swarm_board))
        .route("/instances/{id}/chat/commands", get(super::chat::commands))
        .route("/instances/{id}/chat/sessions", get(super::chat::sessions))
        .route("/instances/{id}/chat/branch", get(super::branch::get).post(super::branch::create))
        .route("/instances/{id}/chat/super/control", post(super::orchestration::control))
        .route("/instances/{id}/chat/super/events", get(super::orchestration::events))
        .route("/instances/{id}/chat/mentions", get(super::chat::mentions))
        .route("/instances/{id}/chat/prompts", get(super::chat::prompts))
        .route("/instances/{id}/chat/input", post(super::chat::input))
        .route("/instances/{id}/chat/edit", post(super::chat::edit))
        .route("/instances/{id}/chat/rename", post(super::chat::rename))
        .route("/instances/{id}/chat/later/take", post(super::chat::later_take))
        .route("/instances/{id}/chat/btw", post(super::chat::btw).delete(super::chat::btw_close))
        .route("/instances/{id}/chat/background", post(super::chat::background))
        .route("/instances/{id}/chat/resume-once", post(super::chat::resume_once))
        .route("/instances/{id}/chat/interrupt", post(super::chat::interrupt))
        .route("/instances/{id}/chat/permission", post(super::chat::permission))
        .route("/instances/{id}/chat/plan", post(super::chat::plan))
        .route("/instances/{id}/chat/relaunch", post(super::chat::relaunch))
        .route("/instances/{id}/chat/switch-profile", post(super::chat::switch_profile))
        .route("/instances/{id}/chat/adopt", post(super::chat::adopt))
        .route("/instances/{id}/chat/setting", post(super::chat::setting))
        .route("/instances/{id}/chat/tasks", get(super::chat::tasks))
        .route("/instances/{id}/chat/models", get(super::chat::models))
        .route("/instances/{id}/chat/usage", get(super::chat::usage).post(super::chat::refresh_usage))
        .route("/instances/{id}/chat/resets", get(super::chat::resets).post(super::chat::use_reset))
        .route("/instances/{id}/chat/worktrees", get(super::chat::worktrees))
        .route("/instances/{id}/chat/worktree", post(super::chat::worktree))
        .route("/instances/{id}/chat/files", get(super::chat::files))
        .route("/instances/{id}/chat/file", get(super::chat::file))
        .route("/instances/{id}/chat/artifacts", get(super::chat::artifacts))
        .route("/instances/{id}/chat/setup", get(super::chat::setup))
        .route("/instances/{id}/chat/hooks", post(super::chat::hooks_answer))
        .route("/instances/{id}/chat/codex-update", post(super::chat::codex_update))
        .route("/instances/{id}/chat/artifact", get(super::chat::artifact))
        .route("/instances/{id}/chat/changes", get(super::chat::changes))
        .route("/instances/{id}/chat/config", get(super::chat::config))
        .route("/instances/{id}/chat/config/rule", post(super::chat::config_rule))
        .route("/instances/{id}/chat/config/mcp", post(super::chat::config_mcp))
        .route("/instances/{id}/chat/codex-login", post(super::chat::codex_login))
        .route("/instances/{id}/chat/codex-login/cancel", post(super::chat::codex_login_cancel))
        .route("/instances/{id}/chat/codex-apps", get(super::chat::codex_apps))
        .route("/instances/{id}/chat/codex-skills", get(super::chat::codex_skills).post(super::chat::codex_skill_toggle))
        .route("/instances/{id}/chat/codex-mcp", get(super::chat::codex_mcp))
        .route("/instances/{id}/chat/status", get(super::chat::status_view))
        .route("/instances/{id}/chat/plugins", get(super::chat::plugins).post(super::chat::plugin_op))
        .route("/instances/{id}/chat/agents", get(super::chat::agents).post(super::chat::agent_op))
        .route("/instances/{id}/chat/config/hook", post(super::chat::config_hook))
        .route("/instances/{id}/chat/config/sandbox", post(super::chat::config_sandbox))
        .route("/instances/{id}/chat/config/memory", post(super::chat::config_memory))
        .route("/instances/{id}/chat/codex-extras", get(super::chat::codex_extras))
        .route("/instances/{id}/chat/codex-feature", post(super::chat::codex_feature))
        .route("/instances/{id}/chat/feedback", post(super::chat::feedback))
        .route("/instances/{id}/chat/oauth-forward", post(super::chat::oauth_forward))
        .route("/instances/{id}/chat/codex-mcp/login", post(super::chat::codex_mcp_login))
        .route("/instances/{id}/chat/task/output", get(super::chat::task_output))
        .route("/instances/{id}/chat/task/stop", post(super::chat::task_stop))
        .route("/instances/{id}/chat/dialog", post(super::chat::dialog))
        .route("/instances/{id}/focus", post(session_focus_action))
        .route("/instances/{id}/chat/seen", post(super::chat::seen))
        .route("/ssh/hosts", get(ssh_list).post(ssh_create))
        .route("/ssh/keys", get(ssh_keys))
        .route("/ssh/keys/info", post(ssh_key_info))
        .route("/ssh/keys/system", get(ssh_system_keys))
        .route("/ssh/hosts/{id}", put(ssh_update).delete(ssh_delete))
        .route("/ssh/hosts/{id}/open", post(ssh_open))
        .route("/ssh/hosts/{id}/test", post(ssh_test))
        .route("/ssh/hosts/{id}/ai", put(ssh_allow_ai))
        .route("/ssh/test", post(ssh_test_draft))
        // 从另一台电脑导入（docs/SSH_TRANSFER.md）：旧电脑这边
        .route("/ssh/transfer/list", post(xfer_list))
        .route("/ssh/transfer/start", post(xfer_start))
        .route("/ssh/transfer/reveal", post(xfer_reveal))
        .route("/ssh/transfer/fetch", post(xfer_fetch))
        .route("/ssh/transfer/cancel", post(xfer_cancel))
        .route("/ssh/transfer/pending", get(xfer_pending))
        .route("/ssh/transfer/settings", get(xfer_settings).put(put_xfer_settings))
        .route("/ssh/transfer/log", get(xfer_log))
        .route("/ssh/transfer/{id}/approve", post(xfer_approve))
        .route("/ssh/transfer/{id}/reject", post(xfer_reject))
        .route("/ssh/transfer/{id}/email-code", post(xfer_email_code))
        // 新电脑这边
        .route("/ssh/import/sources", get(import_sources))
        .route("/ssh/import/hosts", post(import_hosts))
        .route("/ssh/import/start", post(import_start))
        .route("/ssh/import/{id}", get(import_view))
        .route("/ssh/import/{id}/cancel", post(import_cancel))
        .route("/fs/list", get(fs_list))
        .route("/fs/download", get(fs_download))
        .route("/fs/preview", get(fs_preview))
        .route("/office/engine", get(office_engine).post(office_engine_start))
        .route("/office/engine/{file}", get(office_engine_file))
        .route("/fs/mkdir", post(fs_mkdir))
        .route("/fs/rename", post(fs_rename))
        .route("/fs/delete", post(fs_delete))
        .route("/fs/uploads", post(fs_upload))
        .route("/fs/move", post(fs_move))
        .route("/fs/copy", post(fs_copy))
        .route("/fs/trash", post(fs_trash))
        .route("/fs/restore", post(fs_restore))
        .route("/fs/search", get(fs_search))
        .route("/fs/recent", post(fs_recent))
        .route("/fs/zip", get(fs_zip))
        .route("/fs/write", post(fs_write).layer(DefaultBodyLimit::max(10 << 20)))
        .route("/fs/read", get(fs_read))
        .route("/fs/stat", get(fs_stat))
        .route("/fs/exists", post(fs_exists))
        .route("/fs/site", post(fs_site_open))
        .route("/fs/site/{token}/{*rest}", get(fs_site_file))
        .route("/fs/reveal", post(fs_reveal))
        .route("/fs/thumb", get(fs_thumb))
        .route("/fs/archive", get(fs_archive))
        .route("/fs/archive/read", get(fs_archive_read))
        .route("/fs/archive/extract", post(fs_archive_extract))
        .route("/fs/head", get(fs_head))
        .route("/fs/tail", get(fs_tail))
        .route("/relay/reconnect", post(relay_reconnect))
        .route("/relays", get(list_relays))
        .route("/relays/preference", put(set_relay))
        .route("/guard", get(get_guard).put(put_guard))
        .route("/prompts", get(get_prompts).post(create_prompt))
        .route("/prompts/seed", post(seed_prompts))
        .route("/prompts/{id}", put(update_prompt).delete(delete_prompt))
        // 对话宠物（docs/PET_PACK.md §6.2）
        .route("/pets", get(pets_list))
        .route("/pets/settings", get(pets_settings).put(put_pets_settings))
        .route("/pets/current", get(pets_current))
        .route("/pets/version", get(pets_version))
        .route("/pets/gen-models", get(pets_gen_models))
        .route("/draft/models", get(draft_models))
        .route("/draft/model_memory", post(draft_model_memory))
        .route("/draft/launch", get(draft_launch).post(put_draft_launch))
        .route("/draft/commands", get(draft_commands))
        .route("/draft/mentions", get(draft_mentions))
        .route("/pets/devices", get(pets_devices))
        .route("/pets/devices/{device}", get(pets_device_list))
        .route("/pets/import", post(pets_import).layer(DefaultBodyLimit::max(crate::pets::MAX_PACK as usize + (1 << 20))))
        .route("/pets/import-path", post(pets_import_path))
        .route("/pets/from-github", post(pets_github_scan))
        .route("/pets/from-github/install", post(pets_github_install))
        .route("/pets/from-github/preview/{token}/{index}", get(pets_github_preview))
        .route("/pets/from-device", get(pets_device_jobs).post(pets_device_import))
        .route("/pets/{source}/{id}", get(pets_manifest).delete(pets_delete))
        .route("/pets/{source}/{id}/export", get(pets_export))
        .route("/pets/{source}/{id}/file/{*name}", get(pets_file))
        .route("/pets/{source}/{id}/bond", post(pets_bond))
        .route("/pets/{source}/{id}/lines", get(pets_lines).post(pets_lines_generate))
        .route("/pets/{source}/{id}/lines/active", put(pets_lines_active))
        .route("/pets/{source}/{id}/lines/export", get(pets_lines_export))
        .route("/pets/{source}/{id}/lines/import", post(pets_lines_import).layer(DefaultBodyLimit::max(8 << 20)))
        .route("/pets/{source}/{id}/lines/sets/{set}", patch(pets_lines_rename).delete(pets_lines_delete))
        .route("/desktop/pet", get(desk_pet_get).put(desk_pet_put))
        .route("/desktop/downloads", get(desktop_downloads_list).post(desktop_downloads_start))
        .route("/desktop/downloads/clear", post(desktop_downloads_clear))
        .route("/desktop/downloads/{id}", delete(desktop_downloads_remove))
        .route("/desktop/downloads/{id}/cancel", post(desktop_downloads_cancel))
        .route("/desktop/downloads/{id}/retry", post(desktop_downloads_retry))
        .route("/desktop/downloads/{id}/reveal", post(desktop_downloads_reveal))
        .route("/desktop/downloads/{id}/open", post(desktop_downloads_open))
        .route("/instances/{id}/pet", get(instance_pet))
        .route("/instances/{id}/pet/file/{source}/{pid}/{*name}", get(instance_pet_file))
        .route("/tips", get(get_tips).post(mark_tips).delete(reset_tips))
        .route("/settings", get(get_settings).put(put_settings))
        .route("/sync", get(get_sync).put(put_sync))
        .route("/sync/exchange", post(sync_exchange))
        .route("/notify", get(super::notify::get))
        .route("/notify/rules", put(super::notify::put_rules))
        .route("/notify/foreground", post(super::notify::foreground))
        .route("/notify/hooks", put(super::notify::put_hook))
        .route("/notify/hooks/{id}", delete(super::notify::delete_hook))
        .route("/notify/hooks/{id}/test", post(super::notify::test_hook))
        .route("/projects", get(get_projects).put(put_projects))
        .route("/git/remotes", post(git_remotes))
        .route("/history", get(list_history))
        .route("/history/marks", put(put_history_mark))
        .route("/history/folders", get(history_folders))
        .route("/history/folders/events", get(folders_events))
        .route("/docker/containers", get(docker_containers))
        .route("/docker/containers/{name}", get(docker_probe))
        .route("/docker/containers/{name}/fs", get(docker_fs))
        .route("/history/{agent}/{id}", get(history_preview))
        .route("/device/name", put(put_device_name))
        .route("/access", get(get_access).put(put_access))
        .route("/public-https", get(get_public_https).put(put_public_https))
        .route("/connection", get(get_connection).put(put_connection))
        .route("/connection/test", post(post_connection_test))
        .route("/mcp", get(get_mcp).put(put_mcp))
        .route("/mcp/install", post(mcp_install))
        .route("/mcp/uninstall", post(mcp_uninstall))
        .route("/skills", get(skills_list))
        .route("/skills/restore", post(skills_restore))
        .route("/skills/share", post(skills_share))
        .route("/skills/team/{name}", delete(skills_team_delete))
        .route("/skills/project-pins", put(skills_project_pins_put))
        .route("/skills/{root}/{name}", get(skills_detail).delete(skills_delete))
        .route("/shells", get(get_shells))
        .route("/tools", get(get_tools))
        .route("/tools/install", post(install_tool))
        .route("/tools/install/{tool}", get(install_job))
        .route("/ai/summary", get(ai_summary))
        .route("/ai/network-check", post(ai_network_check))
        .route("/agent-updates", get(agent_updates))
        .route("/agent-updates/check", post(agent_updates_check))
        .route("/agent-updates/{tool}", put(agent_update_set))
        .route("/agent-updates/{tool}/update", post(agent_update_start))
        .route("/agent-updates/{tool}/repair", post(agent_update_repair))
        .route("/diag", get(diag_list))
        .route("/diag/clear", post(diag_clear))
        .route("/diag/ui-error", post(diag_ui_error))
        .route("/diag/bundle", get(diag_bundle))
        .route("/diag/bundle.txt", get(diag_bundle_text))
        .route("/diag/report", post(diag_report))
        .route("/promotions", get(promotions))
        .route("/model-team/{engine}/{id}", put(set_team_profile))
        .route("/model-providers", get(get_model_providers))
        .route("/model-presets", get(model_presets))
        .merge(super::translator_api::routes())
        .route("/codex-profiles", get(get_codex_profiles).post(add_codex_profile))
        .route("/codex-profiles/auto-switch", put(set_codex_auto_switch))
        .route("/codex-profiles/default", put(set_default_codex_profile))
        .route("/codex-profiles/{id}", put(update_codex_profile).delete(delete_codex_profile))
        .route("/codex-profiles/{id}/status", get(codex_profile_status))
        .route("/codex-profiles/{id}/login", get(codex_login_state).post(login_codex_profile).delete(cancel_codex_login))
        .route("/codex-profiles/{id}/login/callback", post(codex_login_callback))
        .route("/codex-profiles/{id}/logout", post(logout_codex_profile))
        .route("/codex-profiles/{id}/usage", post(codex_profile_usage))
        .route("/codex-profiles/test", post(test_codex_profile))
        .route("/codex-profiles/provider-models", post(codex_provider_models))
        .route("/codex-profiles/catalog", get(codex_catalog))
        .route("/codex-profiles/{id}/tuning", put(set_codex_tuning))
        .route("/codex-profiles/{id}/tuning/current", get(codex_tuning_current))
        .route("/usage-stats", get(usage_stats))
        .route("/usage-stats/scan", post(usage_stats_scan))
        .route("/usage-stats/pricing", post(usage_stats_pricing))
        .route("/model-routes/{engine}/{id}/probe", post(probe_model_route))
        .route("/claude-profiles", get(get_claude_profiles).post(add_claude_profile))
        .route("/claude-profiles/default", put(set_default_claude_profile))
        .route("/claude-profiles/{id}", put(update_claude_profile).delete(delete_claude_profile))
        .route("/claude-profiles/{id}/status", get(claude_profile_status))
        .route("/claude-profiles/{id}/logout", post(logout_claude_profile))
        .route("/claude-profiles/test", post(test_claude_profile))
        .route("/claude-profiles/provider-models", post(claude_provider_models))
        .route("/claude-profiles/{id}/usage", post(claude_profile_usage))
        .route("/claude-profiles/{id}/tuning", put(set_claude_tuning))
        .route("/claude-profiles/{id}/tuning/current", get(claude_tuning_current))
        .route("/ollama", get(ollama))
        .route("/claude-profiles/{id}/login", post(login_claude_profile))
        .route("/agy-profiles", get(get_agy_profiles).post(add_agy_profile))
        .route("/agy-profiles/default", put(set_default_agy_profile))
        .route("/agy-profiles/auto-switch", put(set_agy_auto_switch))
        .route("/agy-profiles/{id}", put(update_agy_profile).delete(delete_agy_profile))
        .route("/agy-profiles/{id}/status", get(agy_profile_status))
        .route("/agy-profiles/{id}/logout", post(logout_agy_profile))
        .route("/agy-profiles/{id}/usage", post(agy_profile_usage))
        .route("/agy-profiles/{id}/tuning", put(set_agy_tuning))
        .route("/agy-profiles/{id}/tuning/current", get(agy_tuning_current))
        .route("/agy-profiles/{id}/login", get(agy_login_state).post(login_agy_profile).delete(cancel_agy_login))
        .route("/agy-profiles/{id}/login/code", post(agy_login_code))
        .route("/metrics", get(metrics))
        .route("/metrics/egress", get(metrics_egress))
        .route("/metrics/egress/refresh", post(metrics_egress_refresh))
        .route("/mac/folders", get(mac_folders).post(mac_folders_grant))
        .route("/mac/privacy", post(mac_privacy))
        .route("/update", get(update))
        .route("/update/install", post(update_install))
        .route("/update/download", post(update_download))
        .route("/update/cancel", post(update_cancel))
        .route("/update/rollback", post(update_rollback))
        .route("/update/patch/apply", post(update_patch_apply))
        .route("/update/patch/ack", post(update_patch_ack))
        .route("/update/patch/fail", post(update_patch_fail))
        .route("/update/patch/rollback", post(update_patch_rollback))
        .route("/update/dismiss", post(update_dismiss))
        .route("/restart", post(restart))
        .route("/update/seen", post(update_seen))
        .fallback(|| async { LocalError::not_found() })
        .layer(middleware::from_fn(guard))
        .with_state(app)
}

async fn guard(req: Request, next: Next) -> Response {
    let access = req.extensions().get::<Access>().cloned().unwrap_or(Access::Local);
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        let marked = req.headers().get(CLIENT_HEADER).and_then(|v| v.to_str().ok()) == Some("1")
            // Keep existing local CLI callers working during an upgrade.
            || (access.is_local() && req.headers().get("x-ll-client").and_then(|v| v.to_str().ok()) == Some("1"));
        if !marked || !origin_matches(req.headers(), &access) {
            return LocalError::new("CSRF_FAILED").into_response();
        }
    }
    let mut r = next.run(req).await;
    r.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    r
}

/// 远程访问的功能：要登录且会员有效。本机使用的功能不需要账户，远程打开时由 `gateway::remote_gate` 统一把关。
pub(super) fn require_remote(app: &App) -> R<()> {
    let gate = app.account.gate();
    if gate.allowed() {
        Ok(())
    } else {
        Err(LocalError::locked(gate.reason()))
    }
}

fn require_local(access: &Access) -> R<()> {
    if access.is_local() {
        Ok(())
    } else {
        Err(LocalError::new("REMOTE_FORBIDDEN"))
    }
}

// ---------------- 状态与账户 ----------------

async fn status(State(app): State<App>, Extension(access): Extension<Access>, caller: Option<Extension<crate::actor::Actor>>) -> Json<Value> {
    // 主人的看看账户（用户名、专属地址、登录进行中的状态）只给主人/管理员；共享云机普通成员看不到
    let admin = caller.as_ref().is_some_and(|c| c.can(crate::actor::Perm::Manage));
    let settings = Settings::load(&app.store);
    let quick_workdir = caller.as_ref().map(|actor| session_focus::quick_dir(&app.paths.home, &settings, actor));
    let mut account = app.account.status(access.is_local());
    if !admin {
        if let Some(o) = account.as_object_mut() {
            o.remove("login");
            if o.get("session").is_some_and(|s| !s.is_null()) {
                o.insert("session".into(), json!({}));
            }
        }
    }
    let mut features: Vec<String> = Vec::new();
    for x in app.plugins.features().await {
        if !features.contains(&x) {
            features.push(x);
        }
    }
    let public_direct = *app.direct.public_direct().borrow();
    Json(json!({
        "version": VERSION,
        "patch_id": crate::hotpatch::active_id(),
        "target": crate::paths::target(),
        // 电脑名（别的看看把这台加成共享电脑时显示）
        "device_name": settings.device_name(),
        // 加了共享电脑：没登录或远程打开时也按多台电脑显示
        "shared_pcs": app.shared.any(),
        // 开着的功能（多人协作的操作人署名等，加上插件报的）：界面按它显示署名、“只看我的”
        "features": features,
        "access": if access.is_local() { "local" } else { "remote" },
        "account": account,
        "relay": crate::relay::status(),
        "capabilities": app.instances.capabilities(),
        "settings": settings,
        "quick_workdir": quick_workdir,
        "quick_isolated": quick_workdir.as_ref().is_some_and(|p| p.starts_with(app.paths.home.join("quick-chats"))),
        // 设置在电脑之间同步有没有打开（界面在同步项旁边标一下）
        "sync_enabled": crate::settings_sync::enabled(&app.store),
        "console": app.console_info(),
        "update": app.updater.view(),
        "metrics": app.metrics.brief_for(access.is_local() || admin),
        "public_direct": public_direct,
        "relay_check": if public_direct { None } else { app.relay_watch.view() },
        // 装着的插件、在不在跑（工具菜单里的入口和“运行中”）
        "plugins": app.plugins.brief().await,
        // `looklook restart` 靠它判断已经换成新进程
        "pid": (access.is_local() && admin).then(std::process::id),
    }))
}

#[derive(Deserialize, Default)]
struct LoginReq {
    /// 安装密钥（`looklook login --key`）：平台直接批准，不打开浏览器
    #[serde(default)]
    install_key: Option<String>,
}

/// 发起浏览器授权登录：返回授权码与授权页地址，并在桌面环境自动打开浏览器；进度用 `GET /auth/status` 查询。
async fn login(State(app): State<App>, Extension(access): Extension<Access>, body: Option<Json<LoginReq>>) -> R<Json<Value>> {
    require_local(&access)?;
    let req = body.map(|Json(r)| r).unwrap_or_default();
    let keyed = req.install_key.is_some();
    let start = app.account.start_login(req.install_key).await?;
    if crate::util::has_desktop() && !keyed {
        let url = start.verification_url.clone();
        // xdg-open 等可能阻塞到浏览器返回，放到阻塞线程里。
        tokio::task::spawn_blocking(move || crate::util::open_url(&url));
    }
    Ok(Json(json!(start)))
}

async fn login_status(State(app): State<App>) -> Json<Value> {
    Json(app.account.login_state())
}

async fn login_cancel(State(app): State<App>, Extension(access): Extension<Access>) -> R<Json<Value>> {
    require_local(&access)?;
    app.account.cancel_login();
    Ok(Json(app.account.login_state()))
}

#[derive(Deserialize, Default)]
struct LogoutReq {
    #[serde(default)]
    force: bool,
}

async fn logout(State(app): State<App>, Extension(access): Extension<Access>, body: Option<Json<LogoutReq>>) -> R<Json<Value>> {
    let force = body.map(|b| b.0.force).unwrap_or(false);
    app.account.logout(force).await?;
    crate::downloads::reset();
    Ok(Json(app.account.status(access.is_local())))
}

/// 管理台右上角的“立即重连”：重建远程访问通道（不影响本机、局域网打开）。
async fn relay_reconnect() -> StatusCode {
    crate::relay::request_restart();
    StatusCode::ACCEPTED
}

async fn reconnect(State(app): State<App>) -> Json<Value> {
    app.account.wake();
    Json(json!({}))
}

#[derive(Deserialize)]
struct ServerReq {
    url: String,
}

async fn set_server(State(app): State<App>, Extension(access): Extension<Access>, Json(req): Json<ServerReq>) -> R<Json<Value>> {
    require_local(&access)?;
    app.account.set_server(&req.url).map_err(|e| LocalError::new("SERVER_INVALID").with("detail", e.to_string()))?;
    Ok(Json(app.account.status(true)))
}

async fn account(State(app): State<App>) -> R<Json<Value>> {
    if app.account.session().is_none() {
        return Err(LocalError::new("NOT_LOGGED_IN"));
    }
    // 连不上平台时返回本机缓存的信息。
    let fresh = app.account.account().await.ok();
    let s = app.account.session().ok_or_else(|| LocalError::new("NOT_LOGGED_IN"))?;
    Ok(Json(json!({
        "user": s.user,
        "user_host_url": s.user_host_url,
        "device_id": s.device_id,
        "fresh": fresh.is_some(),
    })))
}

/// 同一账户的电脑与本机保存的共享电脑：
/// 本机打开且未设“只看本机”时返回账户电脑 + 共享电脑；局域网/公网打开时，若本机存有共享电脑，也返回本机 (`self`) + 共享电脑。
async fn rtc_devices(State(app): State<App>, req: Request) -> R<Json<Value>> {
    if req.extensions().get::<Peer>() != Some(&Peer::Local) {
        if !app.shared.any() {
            return Ok(Json(json!({ "items": [], "default": null, "max": 0 })));
        }
        let shared = app.shared.devices().await;
        let me = json!({
            "id": "self", "name": Settings::load(&app.store).device_name(), "os": crate::paths::os_name(),
            "online": true, "terminals": app.instances.ids(), "last_seen_ms": null,
        });
        let items: Vec<Value> = std::iter::once(me).chain(shared).collect();
        return Ok(Json(json!({ "items": items, "default": "self", "max": 0, "local_only": false, "viewer_paths": true })));
    }
    if local_only(&app) {
        return Ok(Json(json!({ "items": [], "default": null, "max": 0, "local_only": true })));
    }
    let session = app.account.session();
    // 共享电脑（crate::shared_pcs）：排在自己的电脑后面；没登录时也有，本机用 `self`
    let shared = if app.shared.any() { app.shared.devices().await } else { Vec::new() };
    let Some(session) = session else {
        if shared.is_empty() {
            return Ok(Json(json!({ "items": [], "default": null, "max": 0 })));
        }
        let me = json!({
            "id": "self", "name": Settings::load(&app.store).device_name(), "os": crate::paths::os_name(),
            "online": true, "terminals": app.instances.ids(), "last_seen_ms": null,
        });
        let items: Vec<Value> = std::iter::once(me).chain(shared).collect();
        return Ok(Json(json!({ "items": items, "default": "self", "max": 0, "local_only": false, "viewer_paths": true })));
    };
    let own = session.device_id;
    let local_ids = app.instances.ids();
    for id in &local_ids {
        app.outbound.remember(id, &own);
    }
    let mut d = app.outbound.devices(&app.account, false).await?;
    if let Some(me) = d.items.iter_mut().find(|x| x.id == own) {
        for id in local_ids {
            if !me.terminals.contains(&id) {
                me.terminals.push(id);
            }
        }
    }
    // ICE 凭证只给本机用，不交给页面
    d.ice_servers.clear();
    let mut v = serde_json::to_value(d).unwrap_or_default();
    if let Some(o) = v.as_object_mut() {
        o.insert("local_only".into(), false.into());
        o.insert("viewer_paths".into(), true.into());
        if let Some(items) = o.get_mut("items").and_then(Value::as_array_mut) {
            items.extend(shared);
        }
    }
    Ok(Json(v))
}

/// 共享电脑列表（电脑页）：访问码只说有没有填。
async fn shared_list(State(app): State<App>) -> R<Json<Value>> {
    Ok(Json(json!({ "items": app.shared.view().await })))
}

#[derive(Deserialize)]
struct SharedAdd {
    url: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    remark: String,
}

async fn shared_add(State(app): State<App>, peer: Option<Extension<Peer>>, Json(r): Json<SharedAdd>) -> R<Json<Value>> {
    let here = peer.is_some_and(|p| p.0 == Peer::Local);
    Ok(Json(app.shared.add(&r.url, &r.code, &r.remark, app.ui_addr.port(), here).await?))
}

#[derive(Deserialize)]
struct SharedEdit {
    #[serde(default)]
    remark: Option<String>,
    /// 新的访问码；空字符串表示清掉
    #[serde(default)]
    code: Option<String>,
}

async fn shared_edit(State(app): State<App>, Path(id): Path<String>, Json(r): Json<SharedEdit>) -> R<Json<Value>> {
    Ok(Json(app.shared.update(&id, r.remark.as_deref(), r.code.as_deref()).await?))
}

async fn shared_remove(State(app): State<App>, Path(id): Path<String>) -> R<StatusCode> {
    app.shared.remove(&id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// 本机 App 连着的其他电脑走的路与往返时间（电脑菜单里的色点，`rtc::outbound`）。
async fn rtc_paths(State(app): State<App>, peer: Option<Extension<Peer>>) -> Json<Value> {
    if peer.map(|p| p.0) != Some(Peer::Local) {
        return Json(json!({ "items": {} }));
    }
    Json(json!({ "items": app.outbound.paths().await, "states": app.outbound.states() }))
}

/// 本机 App 连哪些电脑只直连（`rtc::outbound::direct_only`）。
async fn get_direct_only() -> Json<Value> {
    Json(json!({ "items": crate::rtc::outbound::direct_only_list() }))
}

#[derive(Deserialize)]
struct DirectOnlyReq {
    device: String,
    on: bool,
}

/// 改了马上断开到那台电脑的连接，下一个请求按新设置重连。只给本机打开的管理台（只有它连其他电脑）。
async fn put_direct_only(State(app): State<App>, peer: Option<Extension<Peer>>, Json(r): Json<DirectOnlyReq>) -> Result<Json<Value>, LocalError> {
    if peer.map(|p| p.0) != Some(Peer::Local) {
        return Err(LocalError::new("REMOTE_FORBIDDEN"));
    }
    crate::rtc::outbound::set_direct_only(&app.store, &r.device, r.on)?;
    app.outbound.close(&r.device);
    tracing::info!(device = %r.device, on = r.on, "本机连这台电脑只直连");
    Ok(get_direct_only().await)
}

const LOCAL_ONLY_KEY: &str = "local_only";

/// 本机 App 的“只看本机”：不显示同一账户的其他电脑，所有请求都留在本机（不经平台、不建 WebRTC）。
pub fn local_only(app: &App) -> bool {
    app.store.get::<bool>(LOCAL_ONLY_KEY).ok().flatten().unwrap_or(false)
}

#[derive(Deserialize)]
struct LocalOnlyReq {
    on: bool,
}

/// 只有这台电脑自己打开的管理台能改（局域网、远程打开时看不到其他电脑的列表，也就没有这个开关）。
async fn put_local_only(State(app): State<App>, peer: Option<Extension<Peer>>, Json(req): Json<LocalOnlyReq>) -> R<Json<Value>> {
    if peer.map(|p| p.0) != Some(Peer::Local) {
        return Err(LocalError::new("REMOTE_FORBIDDEN"));
    }
    app.store.set(LOCAL_ONLY_KEY, &req.on)?;
    Ok(Json(json!({ "local_only": req.on })))
}

/// 账户页面（`/api/platform/*`）：本机或局域网打开管理台时，由这台电脑签名转发到平台（服务端 `/api/client/v1/web/*`）。
/// 远程打开时管理台直接请求用户站的 `/_ll/web/*`，不经过这里。
async fn platform_web(State(app): State<App>, Path(rest): Path<String>, req: Request) -> Response {
    if let Some(resp) = crate::cloud_space::reject_if_shared_pc(req.headers()) {
        return resp;
    }
    const LIMIT: usize = 64 * 1024;
    let method = req.method().as_str().to_string();
    let query = req.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    // 路径只允许平台接口用到的字符，免得拼出别的路径
    if !rest.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_/".contains(&b)) || rest.contains("//") {
        return LocalError::not_found().into_response();
    }
    let body = match axum::body::to_bytes(req.into_body(), LIMIT).await {
        Ok(b) if b.is_empty() => None,
        Ok(b) => Some(b.to_vec()),
        Err(_) => return LocalError::new("VALIDATION_FAILED").into_response(),
    };
    match app.account.web(&method, &format!("{rest}{query}"), body).await {
        Ok((204, _)) => StatusCode::NO_CONTENT.into_response(),
        Ok((status, bytes)) => (
            StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            bytes,
        )
            .into_response(),
        Err(e) => LocalError::from(e).into_response(),
    }
}

// ---------------- 终端 ----------------

/// 识别到的终端；管理台不是在这台电脑上打开时为空（窗口会弹在这台电脑上，人不在跟前没用）
async fn native_terminals(State(app): State<App>, peer: Option<Extension<Peer>>) -> Json<Value> {
    let here = peer.is_some_and(|Extension(p)| p == Peer::Local);
    let items = if here { tokio::task::spawn_blocking(crate::native_term::detect).await.unwrap_or_default() } else { Vec::new() };
    let default = Settings::load(&app.store).native_terminal;
    let default = items.iter().any(|t| t.id == default).then_some(default);
    Json(json!({ "items": items, "default": default }))
}

#[derive(Deserialize)]
struct OpenNativeReq {
    /// 会话 id
    id: String,
    /// 会话在同一账户的另一台电脑上：那台电脑的设备 id（不填或是本机 = 这台电脑上的会话）
    device: Option<String>,
    /// 不填用设置里的默认终端
    terminal: Option<String>,
}

/// 用这台电脑上的终端打开会话。路径里不带会话 id，`gateway::to_peer` 不会把它转给别的电脑：
/// 窗口总是弹在这台电脑上，会话在别的电脑上时窗口里的 `looklook attach --device` 再经本机主进程连过去。
async fn open_native(State(app): State<App>, peer: Option<Extension<Peer>>, Json(req): Json<OpenNativeReq>) -> R<Json<Value>> {
    // 窗口弹在这台电脑上：只给在这台电脑跟前的人（局域网里的别的设备也不行）
    if !peer.is_some_and(|Extension(p)| p == Peer::Local) {
        return Err(LocalError::new("NATIVE_TERM_HERE_ONLY"));
    }
    let plain = |s: &str| !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    let id = req.id;
    if !plain(&id) {
        return Err(LocalError::invalid("id", "invalid"));
    }
    let own = app.account.session().map(|s| s.device_id);
    let device = req.device.filter(|d| !d.is_empty() && Some(d) != own.as_ref());
    match &device {
        Some(d) if !plain(d) => return Err(LocalError::invalid("device", "invalid")),
        // 别的电脑上的会话在不在跑由那台电脑说了算（attach 连不上会在窗口里说）
        Some(_) => {}
        None => {
            if app.instances.endpoint(&id).await.is_none() {
                return Err(LocalError::new("NOT_RUNNING"));
            }
        }
    }
    let term = req.terminal.filter(|t| !t.is_empty()).unwrap_or_else(|| Settings::load(&app.store).native_terminal);
    let home = app.paths.home.clone();
    tokio::task::spawn_blocking(move || crate::native_term::open(&term, &home, &id, device.as_deref()))
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| LocalError::new("NATIVE_TERM_FAILED").with("error", e.to_string()))?;
    Ok(Json(json!({ "ok": true })))
}

fn strip_update_notes(status: &mut Value) {
    if let Some(u) = status.get_mut("update").and_then(Value::as_object_mut) {
        u.remove("notes");
        if let Some(p) = u.get_mut("patch").and_then(Value::as_object_mut) {
            if let Some(latest) = p.get_mut("latest").and_then(Value::as_object_mut) {
                latest.remove("notes");
            }
        }
        if let Some(j) = u.get_mut("job").and_then(Value::as_object_mut) {
            j.remove("notes");
        }
    }
}

async fn update_notes(State(app): State<App>) -> Json<Value> {
    let u = app.updater.view();
    Json(json!({
        "notes": u.get("notes").cloned().unwrap_or(Value::Null),
        "patch_notes": u.pointer("/patch/latest/notes").cloned().unwrap_or(Value::Null),
        "job_notes": u.pointer("/job/notes").cloned().unwrap_or(Value::Null),
    }))
}

async fn diag_traffic() -> Json<Value> {
    Json(super::traffic::snapshot())
}

async fn metrics_events(
    State(app): State<App>,
    Extension(access): Extension<Access>,
    caller: Option<Extension<crate::actor::Actor>>,
    Query(q): Query<super::push::Since>,
) -> impl IntoResponse {
    let allow = access.is_local() || caller.as_ref().is_some_and(|c| c.can(crate::actor::Perm::Manage));
    super::push::sse(q.since, vec![], std::time::Duration::from_secs(10), move || {
        let app = app.clone();
        async move { Some(json!({ "metrics": app.metrics.brief_for(allow) })) }
    })
}

/// 推送（§6）：快照与 `/api/status` 一样；账户、远程通道状态变了立即推，其余（升级进度、插件功能、电脑名）5 s 在本机重算、变了才推。
async fn status_events(
    State(app): State<App>,
    Extension(access): Extension<Access>,
    caller: Option<Extension<crate::actor::Actor>>,
    Query(q): Query<super::push::Since>,
) -> impl IntoResponse {
    let wake = vec![app.account.subscribe(), crate::relay::status_changes()];
    super::push::sse(q.since, wake, std::time::Duration::from_secs(5), move || {
        let (app, access, caller) = (app.clone(), access.clone(), caller.clone());
        async move {
            let mut v = status(State(app), Extension(access), caller).await.0;
            strip_update_notes(&mut v);
            Some(v)
        }
    })
}

const WORKING_SET_STOPPED_LIMIT: usize = 40;

struct SharedInstancesEntry {
    at: std::time::Instant,
    val: Value,
}

struct SharedInstancesHub {
    cache: std::sync::Mutex<std::collections::HashMap<String, SharedInstancesEntry>>,
    rings: std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<super::push::DeltaRing>>>,
}

fn instances_hub() -> &'static SharedInstancesHub {
    static HUB: std::sync::OnceLock<SharedInstancesHub> = std::sync::OnceLock::new();
    HUB.get_or_init(|| SharedInstancesHub {
        cache: std::sync::Mutex::new(std::collections::HashMap::new()),
        rings: std::sync::Mutex::new(std::collections::HashMap::new()),
    })
}

fn actor_cache_key(caller: &crate::actor::Actor, working_set: bool) -> String {
    format!("{}:{}:{}", if caller.is_owner() { "owner" } else { caller.user_id() }, caller.org_id().unwrap_or(""), if working_set { "ws" } else { "all" })
}

/// 推送（§6）：默认推送活跃工作集（全部运行中 + 有提醒 + 最近 40 条已停止会话），共享缓存与 64 版本增量环。
async fn instances_events(State(app): State<App>, caller: crate::actor::Actor, Query(q): Query<super::push::Since>) -> impl IntoResponse {
    let wake = app.instances.subscribe();
    let working_set = q.scope.as_deref() != Some("all");
    let key = actor_cache_key(&caller, working_set);
    let ring = {
        let mut rings = instances_hub().rings.lock().unwrap_or_else(|e| e.into_inner());
        rings.entry(key.clone()).or_insert_with(|| std::sync::Arc::new(super::push::DeltaRing::default())).clone()
    };
    super::push::instances_sse_with_ring(q, vec![wake], std::time::Duration::from_secs(2), Some(ring), move || {
        let (app, caller, key) = (app.clone(), caller.clone(), key.clone());
        async move {
            {
                let cache = instances_hub().cache.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(hit) = cache.get(&key) {
                    if hit.at.elapsed() < std::time::Duration::from_millis(1200) {
                        return Some(hit.val.clone());
                    }
                }
            }
            let val = list_instances_inner(&app, &caller, working_set).await.ok()?;
            let mut cache = instances_hub().cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.insert(key, SharedInstancesEntry { at: std::time::Instant::now(), val: val.clone() });
            Some(val)
        }
    })
}

/// 推送（§6）：按工作目录增量的项目历史流；30 s 兜底重算。
async fn folders_events(State(app): State<App>, Query(f): Query<FoldersQuery>, Query(q): Query<super::push::Since>) -> impl IntoResponse {
    let wake = app.instances.subscribe();
    super::push::folders_sse(q, vec![wake], std::time::Duration::from_secs(30), move || {
        let (app, f) = (app.clone(), FoldersQuery { per: f.per, scope: f.scope.clone() });
        async move { history_folders(State(app), Query(f)).await.ok().map(|j| j.0) }
    })
}

/// 推送（§6）：快照与 `/api/assistant/summary` 一样，2 s 在本机重算、变了才推。
async fn summary_events(State(app): State<App>, caller: crate::actor::Actor, Query(q): Query<super::push::Since>) -> impl IntoResponse {
    super::push::sse(q.since, vec![], std::time::Duration::from_secs(2), move || {
        let (app, caller) = (app.clone(), caller.clone());
        async move { Some(super::assistant::summary(State(app), caller).await.0) }
    })
}

fn can_read_instance(app: &App, actor: &crate::actor::Actor, id: &str) -> bool {
    if actor.is_owner() {
        return true;
    }
    if !app.instances.is_private(id) {
        return true;
    }
    app.instances.created_by(id).as_deref().unwrap_or(crate::actor::OWNER) == actor.user_id()
}

async fn list_instances(State(app): State<App>, caller: crate::actor::Actor) -> R<Json<Value>> {
    Ok(Json(list_instances_inner(&app, &caller, false).await?))
}

async fn list_instances_inner(app: &App, caller: &crate::actor::Actor, working_set: bool) -> R<Value> {
    let now = crate::util::system_ms();
    let quick = session_focus::quick_dir(&app.paths.home, &Settings::load(&app.store), caller);
    let dedicated = quick.starts_with(app.paths.home.join("quick-chats"));
    let branch_ids: std::collections::HashSet<String> = app
        .store
        .with(|db| {
            let mut stmt = db.prepare("SELECT DISTINCT id FROM chat_branches")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<std::collections::HashSet<_>>>()
        })
        .unwrap_or_default();
    let mut items: Vec<Value> = app
        .instances
        .list()
        .await?
        .into_iter()
        .filter(|v| can_read_instance(app, caller, &v.row.id))
        .map(|v| {
            let mut row = with_chat_batched(app, v, &branch_ids);
            if dedicated && row["container"].is_null() && row["workdir"].as_str().is_some_and(|dir| std::path::Path::new(dir).parent() == Some(quick.as_path())) {
                row["quick_chat"] = json!(true);
                row["quick_root"] = json!(quick);
            }
            session_focus::restore_result(&app.store, &mut row);
            session_focus::decorate(&app.store, caller, &mut row, now);
            row
        })
        .collect();
    let total = items.len();
    let mut has_more = false;
    if working_set && total > WORKING_SET_STOPPED_LIMIT {
        let mut active = Vec::new();
        let mut stopped = Vec::new();
        for row in items {
            let running = row["running"].as_bool().unwrap_or(false);
            let focused = !row["focus"].is_null() && (row["focus"]["seen"] != true ||
                row["focus"]["previous"].as_array().is_some_and(|rows| rows.iter().any(|r| r["seen"] != true)));
            if running || focused {
                active.push(row);
            } else {
                stopped.push(row);
            }
        }
        if stopped.len() > WORKING_SET_STOPPED_LIMIT {
            stopped.sort_by(|a, b| {
                let ta = a["updated_at"].as_str().or_else(|| a["created_at"].as_str()).unwrap_or("");
                let tb = b["updated_at"].as_str().or_else(|| b["created_at"].as_str()).unwrap_or("");
                tb.cmp(ta)
            });
            stopped.truncate(WORKING_SET_STOPPED_LIMIT);
            has_more = true;
        }
        active.extend(stopped);
        items = active;
    }
    if has_more {
        Ok(json!({ "items": items, "total": total, "has_more": true }))
    } else {
        Ok(json!({ "items": items }))
    }
}

async fn session_focus_action(State(app): State<App>, caller: crate::actor::Actor, Path(id): Path<String>, Json(req): Json<session_focus::Action>) -> R<StatusCode> {
    caller.require(crate::actor::Perm::ReadSession)?;
    let view = app.instances.get(&id).await?;
    if !can_read_instance(&app, &caller, &id) {
        return Err(LocalError::not_found());
    }
    let mut row = with_chat(&app, view);
    session_focus::restore_result(&app.store, &mut row);
    session_focus::apply(&app.store, &caller, &row, req, crate::util::system_ms())?;
    Ok(StatusCode::NO_CONTENT)
}

/// 清理后台会话：在后台跑着的会话（闲置最久的在前），带上自动停止时长（idle_stop.rs）
async fn list_idle(State(app): State<App>) -> R<Json<Value>> {
    let items = crate::idle_stop::list(&app.instances, &app.chat).await;
    let settings = Settings::load(&app.store);
    Ok(Json(json!({ "items": items, "days": settings.idle_stop_days, "minutes": settings.idle_minutes() })))
}

async fn keep_running(State(app): State<App>, Path(id): Path<String>, Json(on): Json<bool>) -> R<StatusCode> {
    app.instances.set_keep_running(&id, on).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct StopIdleReq {
    ids: Vec<String>,
}

/// 停掉勾选的后台会话（会话留着，下次点开重新启动）
async fn stop_idle(State(app): State<App>, Json(req): Json<StopIdleReq>) -> R<Json<Value>> {
    if req.ids.len() > 500 {
        return Err(LocalError::invalid("ids", "too_many"));
    }
    let n = crate::idle_stop::stop(&app.instances, &req.ids).await;
    Ok(Json(json!({ "stopped": n })))
}

/// 界面上正开着这个会话（几分钟报一次）：很久没打开的才会被自动停掉
async fn instance_opened(State(app): State<App>, Path(id): Path<String>) -> R<StatusCode> {
    app.instances.get(&id).await?;
    app.instances.mark_opened(&id);
    Ok(StatusCode::NO_CONTENT)
}

/// 带对话界面的终端加上对话状态（会话卡片上的“等待确认”角标）
fn with_chat(app: &App, v: crate::instances::View) -> Value {
    let branch = app
        .store
        .with(|db| db.query_row("SELECT EXISTS(SELECT 1 FROM chat_branches WHERE id=?)", [&v.row.id], |r| r.get::<_, bool>(0)))
        .unwrap_or(false);
    let mut set = std::collections::HashSet::new();
    if branch {
        set.insert(v.row.id.clone());
    }
    with_chat_batched(app, v, &set)
}

fn with_chat_batched(app: &App, v: crate::instances::View, branch_ids: &std::collections::HashSet<String>) -> Value {
    let chat = v.chat_ui.then(|| app.chat.brief(&v.row.id)).flatten();
    let mut out = serde_json::to_value(v).unwrap_or_default();
    if let Some(id) = out["id"].as_str() {
        let scope = id.to_owned();
        super::orchestration::decorate(app, &scope, &mut out);
        if branch_ids.contains(&scope) {
            out["branch"] = json!(true);
        }
    }
    if let Some(o) = out.as_object_mut() {
        if let Some(c) = chat {
            o.insert("chat".into(), c);
        }
    }
    out
}

#[derive(Deserialize)]
struct CreateReq {
    route_revision: Option<String>,
    #[serde(default)]
    quick_chat: bool,
    #[serde(default)]
    super_session: bool,
    #[serde(flatten)]
    input: Input,
    #[serde(default)]
    start: bool,
}

async fn create_instance(State(app): State<App>, caller: crate::actor::Actor, Json(mut req): Json<CreateReq>) -> R<impl IntoResponse> {
    caller.require(crate::actor::Perm::WriteSession)?;
    if req.quick_chat {
        if req.input.container.is_some() || req.input.resume.is_some() {
            return Err(LocalError::invalid("quick_chat", "invalid"));
        }
        session_focus::prepare_quick(&app.paths.home, &Settings::load(&app.store), &caller, req.input.workdir.as_deref().unwrap_or_default())?;
        req.input.quick_directory = req.input.workdir.as_deref().is_some_and(|dir| std::path::Path::new(dir).parent() == Some(app.paths.home.join("quick-chats").as_path()));
        req.input.private = Some(true);
    }
    // 谁开的：一律记当前操作者
    req.input.created_by = Some(caller.user_id().to_string());
    if !caller.is_owner() && req.input.container.is_none() {
        match req.input.launch.as_deref() {
            Some("claude") => req.input.claude_profile = Some(crate::assistant::team_profile(&app.store,&app.paths.home,"claude",req.input.claude_profile.take())?),
            Some("codex") => req.input.codex_profile = Some(crate::assistant::team_profile(&app.store,&app.paths.home,"codex",req.input.codex_profile.take())?),
            Some("agy") => return Err(LocalError::new("MODEL_TEAM_REQUIRED")),
            _ => {}
        }
    }
    let chat = matches!(req.input.launch.as_deref(), Some("claude" | "codex" | "agy")) && req.input.chat_ui != Some(false);
    if req.super_session {
        if !chat || !caller.is_owner() || req.input.container.is_some() || req.input.resume.is_some() || req.input.prompt.is_some() {
            return Err(LocalError::invalid("super_session", "invalid"));
        }
        req.input.full_access = Some(false);
        req.input.name = Some(format!("超级 · {}", req.input.name.as_deref().unwrap_or_default().chars().take(34).collect::<String>()));
    }
    if let Some(expected) = req.route_revision {
        use crate::{claude_profiles as cp, codex_profiles as xp};
        let signature = match req.input.launch.as_deref() {
            Some("claude") => req.input.claude_profile.as_deref().and_then(|id| cp::get(&app.store, id))
                .map(|p| cp::signature(&app.paths.home, &p)),
            Some("codex") => req.input.codex_profile.as_deref().and_then(|id| xp::get(&app.store, id))
                .map(|p| xp::signature(&app.paths.home, &p)),
            _ => None,
        };
        if !signature.is_some_and(|s| crate::chat::next_profile::revision(&s) == expected) {
            return Err(LocalError::new("MODEL_ROUTE_CHANGED"));
        }
    }
    let v = create_session_mode(&app, req.input, req.start, req.super_session).await?;
    app.controllers.register(&v.row.id, caller.user_id());
    let mut out = json!(v);
    if req.super_session { out["super_session"] = json!(true); }
    Ok((StatusCode::CREATED, Json(out)))
}

fn infer_codex_profile(app: &App, thread_id: &str) -> Option<String> {
    let homes = crate::history::codex_homes_for(&app.paths.home);
    let path = crate::history::codex_rollout_in(&homes, thread_id)?;
    let (isolated, provider) = crate::history::codex_rollout_origin(&path, &app.paths.home);
    if let Some(acc_id) = isolated {
        return crate::codex_profiles::get(&app.store, &acc_id).map(|p| p.id);
    }
    if let Some(pid) = provider.as_deref().and_then(|p| p.strip_prefix(crate::codex_profiles::PROVIDER_PREFIX)) {
        if let Some(p) = crate::codex_profiles::get(&app.store, pid) {
            if crate::codex_profiles::usable(&app.paths.home, &p) {
                return Some(p.id);
            }
        }
    }
    if crate::agents::codex_home().join("auth.json").is_file()
        || std::env::var_os("OPENAI_API_KEY").is_some_and(|v| !v.is_empty())
    {
        return Some(crate::codex_profiles::OFFICIAL.to_string());
    }
    None
}

/// 新建一个会话（会话页“新建”）
pub async fn create_session(app: &App, input: Input, start: bool) -> R<crate::instances::View> {
    create_session_mode(app, input, start, false).await
}

async fn create_session_mode(app: &App, mut input: Input, start: bool, super_session: bool) -> R<crate::instances::View> {
    let mut original_profile = None;
    if input.container.is_none() {
        if let (Some(agent), Some(r)) = (input.launch.as_deref(), input.resume.as_mut()) {
            if crate::history::AGENTS.contains(&agent) && crate::history::valid_id(&r.id) {
                if let Some(target) = crate::history::index::target(app, agent, &r.id).await? {
                    r.id = target.id;
                    original_profile = target.profile;
                }
            }
        }
    }
    let (prompt, resume) = (input.prompt.clone().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()), input.resume.clone());
    // 接着的那段对话已经在某个会话里（在运行或停着）：用那个，不再开第二个（旧版界面、别的入口也一样）
    if let Some(r) = resume.as_ref().filter(|r| !r.fork && input.container.is_none()) {
        let mut views = app.instances.list().await?;
        views.extend(app.instances.archived()?);
        if let Some(id) = crate::history::index::resolve(&app.store, &views, input.launch.as_deref(), &r.id) {
            let v = views.into_iter().find(|v| v.row.id == id).ok_or_else(LocalError::not_found)?;
            if v.row.archived_at.is_some() {
                return Err(LocalError::new("INSTANCE_ARCHIVED"));
            }
            if prompt.is_none() {
                tracing::info!(id, conv = %r.id, "这段对话已经在一个会话里，打开它，不另开");
                return Ok(if start && !v.running { app.instances.start(&id).await? } else { v });
            }
        }
    }
    if let Some(profile) = original_profile {
        let (slot, known) = match input.launch.as_deref() {
            Some("codex") => (&mut input.codex_profile, crate::codex_profiles::get(&app.store, &profile).is_some()),
            Some("claude") => (&mut input.claude_profile, crate::claude_profiles::get(&app.store, &profile).is_some()),
            Some("agy") => (&mut input.agy_profile, crate::agy_profiles::get(&app.store, &profile).is_some()),
            _ => return Err(LocalError::invalid("resume", "invalid")),
        };
        if slot.as_deref().is_none_or(str::is_empty) {
            if !known {
                return Err(LocalError::new("HISTORY_PROFILE_MISSING"));
            }
            *slot = Some(profile);
        }
    } else if input.launch.as_deref() == Some("codex")
        && input.container.is_none()
        && input.codex_profile.as_deref().is_none_or(str::is_empty)
    {
        // 接着或分叉跨账号/供应商的 Codex 历史对话时，自动沿用原对话所属账号或供应商。
        if let Some(r) = resume.as_ref() {
            let app_clone = app.clone();
            let tid = r.id.clone();
            if let Some(profile) = tokio::task::spawn_blocking(move || infer_codex_profile(&app_clone, &tid)).await.ok().flatten() {
                input.codex_profile = Some(profile);
            }
        }
    }
    let v = app.instances.create(input).await?;
    // Register before the SDK warms up and asks MCP for its tool list.
    if super_session {
        if !(app.instances.claude_sdk_mode(&v.row) || app.instances.codex_app_mode(&v.row) || app.instances.agy_acp_mode(&v.row)) {
            let _ = app.instances.delete(&v.row.id).await;
            return Err(LocalError::new("CHAT_UNAVAILABLE"));
        }
        app.store.with(|db| db.execute("INSERT INTO super_sessions(id) VALUES(?)", [&v.row.id]))?;
    }
    initialize_chat(app, &v, prompt, resume, start).await;
    Ok(if start { app.instances.start(&v.row.id).await? } else { v })
}

/// 任务开跑/交接必须在终端启动、任务状态提交后才能派发首句。普通新建仍维持原先的预热顺序。
pub(crate) async fn initialize_chat(
    app: &App,
    v: &crate::instances::View,
    prompt: Option<String>,
    resume: Option<crate::instances::Resume>,
    start: bool,
) {
    // stream-json 的 Claude Code：第一句话、接着哪段对话交给对话界面起的进程（终端里是 shell）；空会话时提前在后台预热
    if app.instances.claude_sdk_mode(&v.row) {
        if prompt.is_some() || resume.is_some() {
            app.instances.forget_first(&v.row.id);
            let (chat, id) = (app.chat.clone(), v.row.id.clone());
            let (prompt, resume) = (prompt.clone(), resume.clone());
            if prompt.is_some() {
                tokio::spawn(async move { chat.sdk_first(&id, prompt, resume).await });
            } else {
                chat.sdk_first(&id, None, resume).await;
            }
        } else if start {
            app.chat.sdk_warm(&v.row.id);
        }
    }
    // 对话模式的 agy：第一句话、接着以前的对话都交给 agy acp；空会话时提前在后台预热 agy acp
    if app.instances.agy_acp_mode(&v.row) {
        if prompt.is_some() || resume.is_some() {
            let (chat, id) = (app.chat.clone(), v.row.id.clone());
            let (prompt, resume) = (prompt.clone(), resume.clone());
            tokio::spawn(async move { chat.agy_first(&id, prompt, resume).await });
        } else if start {
            app.chat.agy_warm(&v.row.id);
        }
    }
    // 对话模式的 Codex：第一句话、接着以前的对话都交给 app-server；后台预热 app-server 不阻塞创建接口
    if app.instances.codex_app_mode(&v.row) && resume.is_some() {
        app.chat.codex_first(&v.row.id, None, resume).await;
    }
    if app.instances.codex_app_mode(&v.row) && prompt.is_some() {
        let (chat, id) = (app.chat.clone(), v.row.id.clone());
        tokio::spawn(async move { chat.codex_first(&id, prompt, None).await });
    }
    if start && app.instances.codex_app_mode(&v.row) {
        let (chat, id, workdir) = (app.chat.clone(), v.row.id.clone(), v.row.workdir.clone());
        tokio::spawn(async move { chat.codex_warm(&id, &workdir).await });
    }
}

// ---------------- macOS：文件夹访问权限 ----------------
//
// AI 工具在桌面、文稿、下载里干活时，macOS 会对每个文件夹各弹一次“是否允许访问”，而且是在命令跑到一半时弹。
// 这里让用户在设置里一次问完（读一下这几个文件夹，系统依次弹窗），或者直接打开“完全磁盘访问权限”一次给全。
// 读文件夹本身就会弹窗，所以只在用户点了按钮时读；平时显示上次的结果。

const MAC_FOLDERS_KEY: &str = "mac_folders";
const MAC_FOLDERS: [&str; 3] = ["Desktop", "Documents", "Downloads"];

fn require_local_mac(access: &Access) -> R<()> {
    if cfg!(target_os = "macos") && access.is_local() && crate::util::has_desktop() {
        Ok(())
    } else {
        Err(LocalError::new("MAC_ONLY"))
    }
}

async fn mac_folders(Extension(access): Extension<Access>, State(app): State<App>) -> R<Json<Value>> {
    require_local_mac(&access)?;
    let saved: Option<Value> = app.store.get(MAC_FOLDERS_KEY)?;
    Ok(Json(saved.unwrap_or_else(|| json!({ "folders": [] }))))
}

/// 依次读一下桌面、文稿、下载：没问过的由系统弹窗问（读的调用会等用户回答）。返回每个文件夹能不能读。
async fn mac_folders_grant(Extension(access): Extension<Access>, State(app): State<App>) -> R<Json<Value>> {
    require_local_mac(&access)?;
    let home = dirs::home_dir().ok_or_else(|| LocalError::new("MAC_ONLY"))?;
    let folders = tokio::task::spawn_blocking(move || {
        MAC_FOLDERS
            .iter()
            .map(|name| {
                let ok = std::fs::read_dir(home.join(name)).is_ok();
                json!({ "key": name.to_ascii_lowercase(), "ok": ok })
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| LocalError::from(anyhow::anyhow!(e)))?;
    let v = json!({ "folders": folders, "checked_at": crate::util::now_rfc3339() });
    app.store.set(MAC_FOLDERS_KEY, &v)?;
    Ok(Json(v))
}

#[derive(Deserialize)]
struct PrivacyQ {
    /// `full_disk`：完全磁盘访问权限；`files`：文件和文件夹
    pane: String,
}

/// 打开系统设置里的隐私页面，让用户自己打开开关。
async fn mac_privacy(Extension(access): Extension<Access>, Json(q): Json<PrivacyQ>) -> R<Json<Value>> {
    require_local_mac(&access)?;
    let anchor = match q.pane.as_str() {
        "full_disk" => "Privacy_AllFiles",
        "files" => "Privacy_FilesAndFolders",
        _ => return Err(LocalError::invalid("pane", "unknown")),
    };
    let url = format!("x-apple.systempreferences:com.apple.preference.security?{anchor}");
    let opened = tokio::task::spawn_blocking(move || crate::util::open_url(&url)).await.unwrap_or(false);
    Ok(Json(json!({ "opened": opened })))
}

async fn get_instance(State(app): State<App>, Path(id): Path<String>) -> R<impl IntoResponse> {
    let view = match app.instances.archived_view(&id)? {
        Some(view) => view,
        None => app.instances.get(&id).await?,
    };
    Ok(Json(with_chat(&app, view)))
}

async fn update_instance(State(app): State<App>, Path(id): Path<String>, Json(input): Json<Input>) -> R<impl IntoResponse> {
    Ok(Json(app.instances.update(&id, input).await?))
}

async fn list_archived(State(app): State<App>, caller: crate::actor::Actor) -> R<Json<Value>> {
    let items: Vec<_> = app.instances.archived()?.into_iter()
        .filter(|v| can_read_instance(&app, &caller, &v.row.id))
        .map(|v| with_chat(&app, v))
        .collect();
    Ok(Json(json!({ "items": items })))
}

#[derive(Deserialize, Default)]
struct ArchiveRequest {
    #[serde(default)]
    stop_running: bool,
}

async fn archive_instance(State(app): State<App>, Path(id): Path<String>, req: Option<Json<ArchiveRequest>>) -> R<Json<Value>> {
    let stop_running = req.is_some_and(|r| r.stop_running);
    if !stop_running && app.chat.brief(&id).is_some() && app.chat.busy(&id) {
        return Err(LocalError::new("INSTANCE_RUNNING"));
    }
    let at = app.instances.archive(&id, stop_running).await?;
    Ok(Json(json!({ "archived_at": at })))
}

#[derive(Deserialize)]
struct ArchiveVersion {
    // 0 表示操作来自普通列表。旧客户端无版本参数，沿用原有删除语义。
    archived_at: Option<i64>,
}

async fn restore_instance(State(app): State<App>, Path(id): Path<String>, Query(q): Query<ArchiveVersion>) -> R<StatusCode> {
    app.instances.restore(&id, q.archived_at).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_instance(State(app): State<App>, Path(id): Path<String>, Query(q): Query<ArchiveVersion>) -> R<StatusCode> {
    app.instances.delete_checked(&id, q.archived_at).await?;
    app.chat.forget(&id);
    app.controllers.release(&id);
    app.cloud.finish_by_instance(&app.account, &id);
    crate::checkpoint::forget(&app.store, &id);
    Ok(StatusCode::NO_CONTENT)
}

async fn start_instance(State(app): State<App>, Path(id): Path<String>) -> R<impl IntoResponse> {
    warm_codex(&app, &id).await;
    Ok(Json(app.instances.start(&id).await?))
}

async fn stop_instance(State(app): State<App>, Path(id): Path<String>) -> R<impl IntoResponse> {
    app.instances.stop(&id).await?;
    app.cloud.finish_by_instance(&app.account, &id);
    Ok(Json(app.instances.get(&id).await?))
}

/// 对话模式的 Codex 终端启动前在后台起好 app-server（见 [`crate::chat::Chat::codex_warm`]），不阻塞启动/重启接口
async fn warm_codex(app: &App, id: &str) {
    if let Some(r) = app.store.instance(id).ok().flatten().filter(|r| app.instances.codex_app_mode(r)) {
        let (chat, id, workdir) = (app.chat.clone(), r.id, r.workdir);
        tokio::spawn(async move { chat.codex_warm(&id, &workdir).await });
    }
}

async fn restart_instance(State(app): State<App>, Path(id): Path<String>) -> R<impl IntoResponse> {
    warm_codex(&app, &id).await;
    Ok(Json(app.instances.restart(&id).await?))
}

async fn instance_logs(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let v = app.instances.get(&id).await?;
    let output = app.instances.recent_output(&id).await;
    Ok(Json(json!({
        // 终端里最近的真实输出（仅 tmux 后端）；为 null 表示没有可读的会话
        "output": output,
        // 终端服务（ttyd）的启动与运行记录
        "text": log_tail(&app.paths.instance_log(&id)),
        "running": v.running,
        "task_alive": v.task_alive,
        "started_at": v.started_at,
        "last_activity_at": v.last_activity_at,
        "error": v.error,
    })))
}

/// 终端里的文字（“选择文字”看法：手机长按、鼠标拖选都能用浏览器自己的选择）。null：不是 tmux 会话，由页面读终端自己的缓冲区。
async fn instance_text(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    app.instances.get(&id).await?;
    Ok(Json(json!({ "text": app.instances.text(&id).await })))
}

// ---------------- 项目的运行按钮（▶，run_actions.rs） ----------------

#[derive(Deserialize)]
struct RunQ {
    workdir: String,
}

/// 运行命令对应的会话（还在的）；会话被删了就忘掉
async fn run_bound(app: &App, workdir: &str, key: &str) -> Option<crate::instances::View> {
    let bkey = crate::run_actions::binding_key(workdir, key);
    let id: String = app.store.get(&bkey).ok().flatten()?;
    match app.instances.get(&id).await {
        Ok(v) => Some(v),
        Err(_) => {
            let _ = app.store.remove(&bkey);
            None
        }
    }
}

/// 界面上要的运行状态：`jobs` 为命令还在跑（面板的 shell 下面还有程序）；拿不到时 null，界面看 `busy`
async fn run_state(app: &App, v: &crate::instances::View) -> Value {
    let jobs = if v.task_alive == Some(true) { crate::proctree::has_children(&app.instances.pane_pids(&v.row.id).await) } else { Some(false) };
    json!({
        "id": v.row.id,
        "running": v.running,
        "task_alive": v.task_alive,
        "busy": v.busy,
        "jobs": jobs,
        "started_at": v.started_at,
    })
}

/// `GET /api/run-actions?workdir=`：这个项目的运行命令（看看记的 + Codex 的）、各自的会话状态、按项目文件猜的建议
async fn run_actions_list(State(app): State<App>, Query(q): Query<RunQ>) -> R<Json<Value>> {
    crate::run_actions::check_workdir(&q.workdir)?;
    let (actions, codex_files) = crate::run_actions::actions(&app.store, &q.workdir);
    let mut items = Vec::with_capacity(actions.len());
    for a in actions {
        let inst = match run_bound(&app, &q.workdir, &a.key).await {
            Some(v) => run_state(&app, &v).await,
            None => Value::Null,
        };
        let mut item = serde_json::to_value(&a).unwrap_or(Value::Null);
        item["inst"] = inst;
        items.push(item);
    }
    let dir = q.workdir.clone();
    let suggestions = blocking(move || Ok(crate::run_actions::suggest(std::path::Path::new(&dir)))).await?;
    Ok(Json(json!({ "actions": items, "codex_files": codex_files, "suggestions": suggestions })))
}

#[derive(Deserialize)]
struct RunSaveReq {
    workdir: String,
    actions: Vec<crate::run_actions::Saved>,
}

/// `PUT /api/run-actions`：保存看看自己的运行命令（整个列表）。Codex 的在它自己的文件里改
async fn run_actions_save(State(app): State<App>, Json(req): Json<RunSaveReq>) -> R<Json<Value>> {
    crate::run_actions::check_workdir(&req.workdir)?;
    let saved = crate::run_actions::save(&app.store, &req.workdir, req.actions)?;
    Ok(Json(json!({ "actions": saved })))
}

#[derive(Deserialize)]
struct RunReq {
    workdir: String,
    key: String,
}

/// `POST /api/run-actions/run`：跑这条命令。有会话就重启它（停掉上次的，重新跑），没有就在项目里新建一个。
/// 只在用户点了 ▶ 时调用；猜出来的建议不会走到这里
async fn run_action_run(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<RunReq>) -> R<Json<Value>> {
    crate::run_actions::check_workdir(&req.workdir)?;
    let a = crate::run_actions::find(&app.store, &req.workdir, &req.key).ok_or_else(LocalError::not_found)?;
    let line = crate::run_actions::command_line(&app.paths.home, &req.workdir, &a)?;
    let name = crate::run_actions::session_name(&a);
    let v = match run_bound(&app, &req.workdir, &a.key).await {
        Some(v) => {
            let id = v.row.id.clone();
            app.controllers.require_write(&id, &caller)?;
            if v.row.command != line || v.row.workdir != a.cwd || v.row.name != name || v.row.launch != "custom" {
                let input = Input { name: Some(name), workdir: Some(a.cwd.clone()), launch: Some("custom".into()), command: Some(line), ..Default::default() };
                app.instances.update(&id, input).await?;
            }
            app.instances.restart(&id).await?
        }
        None => {
            let input = Input {
                name: Some(name),
                workdir: Some(a.cwd.clone()),
                launch: Some("custom".into()),
                command: Some(line),
                name_custom: Some(true),
                auto_start: Some(false),
                ..Default::default()
            };
            let v = app.instances.create(input).await?;
            let id = v.row.id.clone();
            app.store.set(&crate::run_actions::binding_key(&req.workdir, &a.key), &id)?;
            app.store.set(&crate::run_actions::mark_key(&id), &crate::run_actions::Mark { workdir: req.workdir.clone(), key: a.key.clone() })?;
            app.instances.start(&id).await?
        }
    };
    Ok(Json(run_state(&app, &v).await))
}

/// `POST /api/run-actions/stop`：停下这条命令。先像在终端里按 Ctrl+C（输出留着，能看到停在哪）；
/// 3 秒还没停（或者看不出停没停）就把会话整个停掉
async fn run_action_stop(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<RunReq>) -> R<Json<Value>> {
    let Some(v) = run_bound(&app, &req.workdir, &req.key).await else { return Ok(Json(Value::Null)) };
    let id = v.row.id.clone();
    app.controllers.require_write(&id, &caller)?;
    if v.task_alive == Some(true) && app.instances.send_keys(&id, &["C-c"]).await.is_ok() {
        for _ in 0..12 {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            let pids = app.instances.pane_pids(&id).await;
            if pids.is_empty() || crate::proctree::has_children(&pids) == Some(false) {
                let v = app.instances.get(&id).await?;
                return Ok(Json(run_state(&app, &v).await));
            }
        }
    }
    app.instances.stop(&id).await?;
    let v = app.instances.get(&id).await?;
    Ok(Json(run_state(&app, &v).await))
}

// ---------------- 终端文件传输（docs/FILE_TRANSFER.md §4） ----------------

/// 终端当前目录、附件目录，以及面板里有没有本机的 rz / sz。
async fn instance_files(State(app): State<App>, Path(id): Path<String>) -> R<Json<transfer::FilesInfo>> {
    Ok(Json(transfer::files_info(&app.instances, &app.paths, &id).await?))
}

#[derive(Deserialize)]
struct UploadReq {
    /// 原文件名；剪贴板截图可以为空
    #[serde(default)]
    name: String,
    size: u64,
    /// `cwd` | `attach` | `rz`
    dest: String,
}

async fn create_upload(State(app): State<App>, caller: crate::actor::Actor, Path(id): Path<String>, Json(req): Json<UploadReq>) -> R<impl IntoResponse> {
    let dest = transfer::Dest::parse(&req.dest).ok_or_else(|| LocalError::invalid("dest", "enum"))?;
    let c = app.transfers.create_for(&app.instances, &id, &req.name, req.size, dest, caller.user_id()).await?;
    Ok((StatusCode::CREATED, Json(c)))
}

#[derive(Deserialize)]
struct OffsetQ {
    offset: u64,
}

/// 一块原始字节；`offset` 必须等于已收字节数，否则 409 `UPLOAD_OFFSET {received}`，前端从 `received` 续传。
async fn upload_chunk(State(app): State<App>, caller: crate::actor::Actor, Path(uid): Path<String>, Query(q): Query<OffsetQ>, body: axum::body::Bytes) -> R<Json<Value>> {
    app.transfers.verify_owner(&uid, caller.user_id(), caller.can(crate::actor::Perm::Manage)).await?;
    let received = app.transfers.write(&uid, q.offset, body).await?;
    Ok(Json(json!({ "received": received })))
}

async fn finish_upload(State(app): State<App>, caller: crate::actor::Actor, Path(uid): Path<String>) -> R<Json<Value>> {
    app.transfers.verify_owner(&uid, caller.user_id(), caller.can(crate::actor::Perm::Manage)).await?;
    Ok(Json(json!({ "path": app.transfers.finish(&uid).await? })))
}

async fn cancel_upload(State(app): State<App>, caller: crate::actor::Actor, Path(uid): Path<String>) -> R<StatusCode> {
    match app.transfers.verify_owner(&uid, caller.user_id(), caller.can(crate::actor::Perm::Manage)).await {
        Ok(()) => {
            app.transfers.cancel(&uid).await;
            Ok(StatusCode::NO_CONTENT)
        }
        Err(e) if e.code == "NOT_FOUND" => Ok(StatusCode::NO_CONTENT),
        Err(e) => Err(e),
    }
}

#[derive(Deserialize)]
struct PathQ {
    path: String,
    /// 下载接口：`1` = 在页面里播放（音视频，见 [`transfer::download`]）
    #[serde(default)]
    inline: u8,
}

/// 能用管理台的人本来就有完整的 shell，但仍禁止非主人通过文件接口读取看看数据目录（含 `looklook.db` 与密钥）。
async fn download(State(app): State<App>, caller: crate::actor::Actor, Path(id): Path<String>, Query(q): Query<PathQ>, headers: HeaderMap) -> R<Response> {
    deny_looklook_home(&app, &caller, &q.path)?;
    app.instances.get(&id).await?;
    transfer::download(&q.path, &headers, q.inline == 1).await
}

/// 结束本机的 rz / sz（传完、或用户关掉面板）。
async fn end_transfer(State(app): State<App>, Path(id): Path<String>) -> R<StatusCode> {
    transfer::end_transfer(&app.instances, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------- 附件（粘贴的截图、“发给 AI”的文件，docs/FILE_TRANSFER.md §4.4） ----------------

#[derive(Deserialize)]
struct AttachQ {
    #[serde(default)]
    instance: Option<String>,
}

/// 附件列表（新的在前）、附件根目录和保留天数；`?instance=` 只列一个终端的。
async fn list_attachments(State(app): State<App>, Query(q): Query<AttachQ>) -> R<Json<Value>> {
    let paths = app.paths.clone();
    let inst = q.instance.filter(|s| !s.is_empty());
    let items = tokio::task::spawn_blocking(move || transfer::list_attachments(&paths, inst.as_deref())).await.unwrap_or_default();
    Ok(Json(json!({
        "dir": app.paths.uploads().display().to_string(),
        "days": Settings::load(&app.store).normalized().attach_days,
        "items": items,
    })))
}

async fn clear_attachments(State(app): State<App>, Query(q): Query<AttachQ>) -> R<Json<Value>> {
    let paths = app.paths.clone();
    let inst = q.instance.filter(|s| !s.is_empty());
    let removed = tokio::task::spawn_blocking(move || transfer::clear_attachments(&paths, inst.as_deref())).await.unwrap_or(0);
    Ok(Json(json!({ "removed": removed })))
}

async fn get_attachment(State(app): State<App>, Path((inst, name)): Path<(String, String)>, headers: HeaderMap) -> R<Response> {
    transfer::serve_attachment(&app.paths, &inst, &name, &headers).await
}

async fn delete_attachment(State(app): State<App>, Path((inst, name)): Path<(String, String)>) -> R<StatusCode> {
    transfer::delete_attachment(&app.paths, &inst, &name)?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------- 文件夹浏览（新建终端时选工作目录） ----------------

#[derive(Deserialize)]
struct FsQ {
    #[serde(default)]
    path: String,
    #[serde(default, deserialize_with = "de_flag")]
    hidden: bool,
    /// 同时列出文件（终端页的“文件”标签）；默认只列子目录（选工作目录）
    #[serde(default, deserialize_with = "de_flag")]
    files: bool,
    /// 分页（大文件夹，§4.6）：从第几项开始、取多少项；不带 limit 时和以前一样最多 5000 项
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    limit: Option<usize>,
}

/// 查询串布尔值：接受 `1/0`、`true/false`、`yes/no`、`on/off`，空值视为 false
fn de_flag<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let s = String::deserialize(d)?;
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "" | "0" | "false" | "no" | "off" => Ok(false),
        other => Err(serde::de::Error::custom(format!("invalid boolean: {other}"))),
    }
}

#[derive(serde::Serialize)]
struct FsEntry {
    name: String,
    is_dir: bool,
    /// 以下只在 `files=1` 时给出
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mtime_ms: Option<i64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    link: bool,
}

#[derive(serde::Serialize)]
struct FsList {
    path: String,
    parent: Option<String>,
    entries: Vec<FsEntry>,
    /// 这个文件夹一共多少项（分页时 entries 只是其中一段）
    total: usize,
    /// 请求的路径不存在时，返回的是最近的已存在上级目录
    exists: bool,
    /// 没有权限读取这个文件夹（或其上级不让进入）：`entries` 为空，界面按 `os` 给出对应的授权说明
    denied: bool,
    /// 本机系统（`windows` / `macos` / `linux` …），界面据此提示怎么授权
    os: &'static str,
    /// macOS 上被拒时附带本程序路径，方便用户在“完全磁盘访问权限”里手动添加
    #[serde(skip_serializing_if = "Option::is_none")]
    app_path: Option<String>,
    /// 顶层位置：Windows 是各个盘符（`C:\`、`D:\` …），其他系统只有 `/`。界面在 Windows 上据此显示“此电脑”
    roots: Vec<String>,
    /// 用户主目录（“主目录”快捷按钮）
    home: Option<String>,
}

/// `GET /api/fs/list?path=<dir>&hidden=0|1`：只列出子目录。路径为空取用户主目录；
/// 路径不存在时退到最近的已存在上级目录（`exists=false`），方便边输入边浏览。
/// 没有权限时不报错，而是返回 `denied=true` 的空列表，面包屑和“上一级”照常可用。
async fn fs_list(State(app): State<App>, caller: crate::actor::Actor, Query(q): Query<FsQ>) -> R<Json<FsList>> {
    deny_looklook_home(&app, &caller, &q.path)?;
    // 读目录是阻塞调用；macOS 上首次访问受保护文件夹还会等用户在系统弹窗里点选，不能占着异步线程。
    tokio::task::spawn_blocking(move || list_dirs(&q))
        .await
        .map_err(|e| LocalError::from(anyhow::anyhow!(e)))?
        .map(Json)
}

fn list_dirs(q: &FsQ) -> Result<FsList, LocalError> {
    use std::io::ErrorKind;
    let raw = q.path.trim();
    let requested = if raw.is_empty() || raw == "~" {
        dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("/"))
    } else if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        dirs::home_dir().unwrap_or_default().join(rest)
    } else if raw.len() == 2 && raw.ends_with(':') && cfg!(windows) {
        // 只输入盘符（`D:`）是“D 盘当前目录”的意思，这里按盘的根目录理解
        std::path::PathBuf::from(format!("{raw}\\"))
    } else {
        std::path::PathBuf::from(raw)
    };
    if !requested.is_absolute() {
        return Err(LocalError::new("WORKDIR_NOT_FOUND").with("path", raw));
    }
    // 往上找最近的已存在目录。上级不让进入（stat 报权限错误）时也只能往上退，但要记下来：
    // 这时不能说“路径不存在、会自动创建”，而是没有权限。
    let mut dir = requested.clone();
    let mut denied = false;
    loop {
        match std::fs::metadata(&dir) {
            Ok(m) if m.is_dir() => break,
            Err(e) if e.kind() == ErrorKind::PermissionDenied => denied = true,
            _ => {}
        }
        if !dir.pop() {
            return Err(LocalError::new("WORKDIR_NOT_FOUND").with("path", raw));
        }
    }
    let exists = dir == requested;
    let mut entries = Vec::new();
    let mut total = 0;
    match std::fs::read_dir(&dir) {
        Ok(rd) => {
            entries = rd
                .filter_map(|e| e.ok())
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    // 跟随符号链接判断是否目录；目标读不到属性（受保护位置）时按目录项本身的类型算
                    let meta = std::fs::metadata(e.path()).ok();
                    let is_dir = match &meta {
                        Some(m) => m.is_dir(),
                        None => e.file_type().map(|t| t.is_dir()).unwrap_or(false),
                    };
                    if !(is_dir || q.files) || !(q.hidden || !is_hidden(&e, &name)) {
                        return None;
                    }
                    let (size, mtime_ms, link) = if q.files {
                        let mtime = meta.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
                        let link = e.file_type().is_ok_and(|t| t.is_symlink());
                        (meta.as_ref().filter(|m| m.is_file()).map(|m| m.len()), mtime.map(|d| d.as_millis() as i64), link)
                    } else {
                        (None, None, false)
                    };
                    Some(FsEntry { name, is_dir, size, mtime_ms, link })
                })
                .collect();
            // 文件夹在前（选工作目录时本来就只有文件夹）
            entries.sort_by_key(|e| (!e.is_dir, e.name.to_lowercase()));
            total = entries.len();
            match q.limit.filter(|_| q.files) {
                Some(limit) => {
                    entries.drain(..q.offset.min(entries.len()));
                    entries.truncate(limit.clamp(1, 5000));
                }
                None => entries.truncate(if q.files { 5000 } else { 2000 }),
            }
        }
        // Linux/macOS 的 EACCES、EPERM（含 macOS 隐私保护拒绝）和 Windows 的“拒绝访问”都归到这里
        Err(e) if e.kind() == ErrorKind::PermissionDenied => denied = true,
        Err(e) => {
            tracing::debug!(path = %dir.display(), error = %e, "读取文件夹失败");
            return Err(LocalError::new("WORKDIR_NOT_FOUND").with("path", dir.display().to_string()));
        }
    }
    let app_path = (denied && cfg!(target_os = "macos"))
        .then(|| std::env::current_exe().ok().map(|p| p.display().to_string()))
        .flatten();
    Ok(FsList {
        path: dir.display().to_string(),
        parent: dir.parent().map(|p| p.display().to_string()),
        entries,
        total,
        exists,
        denied,
        os: std::env::consts::OS,
        app_path,
        roots: roots(),
        home: dirs::home_dir().map(|p| p.display().to_string()),
    })
}

/// `GET /api/instances/{id}/fs?path=&hidden=`：终端页“文件”标签，列出文件夹和文件；路径为空时从终端的当前目录开始。
/// 挂在终端下面是为了多设备时按终端路由到它所在的电脑；能用管理台的人本来就有完整的 shell，不另加路径限制。
async fn instance_fs(State(app): State<App>, caller: crate::actor::Actor, Path(id): Path<String>, Query(mut q): Query<FsQ>) -> R<Json<FsList>> {
    if q.path.trim().is_empty() {
        q.path = transfer::files_info(&app.instances, &app.paths, &id).await?.cwd;
    } else {
        app.instances.get(&id).await?;
    }
    q.files = true;
    fs_list(State(app), caller, Query(q)).await
}

/// `GET /api/instances/{id}/preview?path=`：预览文件的前 [`transfer::PREVIEW_MAX`] 字节。
/// 只按扩展名给出几种位图类型，其余一律 `text/plain`，并加 `sandbox` CSP：用户目录里的 HTML/SVG 不能在管理台的源上执行。
async fn preview(State(app): State<App>, caller: crate::actor::Actor, Path(id): Path<String>, Query(q): Query<PathQ>) -> R<Response> {
    deny_looklook_home(&app, &caller, &q.path)?;
    app.instances.get(&id).await?;
    transfer::preview(&q.path).await
}

// ---------------- 终端页的 “Git” 标签（git.rs） ----------------

#[derive(Deserialize)]
struct GitQ {
    /// 仓库里的任意目录；空 = 终端当前目录
    #[serde(default)]
    path: String,
    #[serde(default)]
    file: String,
    #[serde(default, deserialize_with = "de_flag")]
    untracked: bool,
    #[serde(default)]
    commit: String,
}

async fn git_dir(app: &App, id: &str, path: &str) -> R<std::path::PathBuf> {
    if path.trim().is_empty() {
        Ok(transfer::files_info(&app.instances, &app.paths, id).await?.cwd.into())
    } else {
        app.instances.get(id).await?;
        Ok(path.trim().into())
    }
}

/// 检查点按会话的工作目录（拍的时候也是这个目录，docs/PLAN_2026-10-27.md §3.3）
fn checkpoint_dir(app: &App, id: &str) -> R<std::path::PathBuf> {
    Ok(app.store.instance(id)?.ok_or_else(LocalError::not_found)?.workdir.into())
}

async fn list_checkpoints(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let dir = checkpoint_dir(&app, &id)?;
    Ok(Json(blocking(move || crate::checkpoint::list(&app.store, &id, &dir)).await?))
}

async fn checkpoint_diff(State(app): State<App>, Path((id, cp)): Path<(String, i64)>) -> R<Json<Value>> {
    let dir = checkpoint_dir(&app, &id)?;
    Ok(Json(blocking(move || crate::checkpoint::diff(&app.store, &id, &dir, cp)).await?))
}

#[derive(Deserialize)]
struct BaseQ {
    path: String,
    /// `first`（默认：会话第一个检查点）/ `turn`（这一轮开始时）
    #[serde(default)]
    at: String,
}

/// 对比模式的基准内容：检查点 → HEAD → 空（checkpoint::base）
async fn checkpoint_base(State(app): State<App>, Path(id): Path<String>, Query(q): Query<BaseQ>) -> R<Json<Value>> {
    let dir = checkpoint_dir(&app, &id)?;
    Ok(Json(blocking(move || crate::checkpoint::base(&app.store, &id, &dir, &q.path, q.at == "turn")).await?))
}

/// AI 正在干活时不恢复（先停下），免得恢复到一半又被改
async fn restore_checkpoint(State(app): State<App>, Path((id, cp)): Path<(String, i64)>) -> R<Json<Value>> {
    let dir = checkpoint_dir(&app, &id)?;
    if app.chat.brief(&id).is_some_and(|b| matches!(b["board"].as_str(), Some("working" | "attn"))) {
        return Err(LocalError::new("CHECKPOINT_BUSY"));
    }
    Ok(Json(blocking(move || crate::checkpoint::restore(&app.store, &id, &dir, cp)).await?))
}

async fn git_status(State(app): State<App>, Path(id): Path<String>, Query(q): Query<GitQ>) -> R<Json<crate::git::Status>> {
    let dir = git_dir(&app, &id, &q.path).await?;
    Ok(Json(blocking(move || crate::git::status(&dir)).await?))
}

async fn git_diff(State(app): State<App>, Path(id): Path<String>, Query(q): Query<GitQ>) -> R<Json<crate::git::Diff>> {
    let dir = git_dir(&app, &id, &q.path).await?;
    Ok(Json(blocking(move || crate::git::diff_file(&dir, &q.file, q.untracked)).await?))
}

async fn git_show(State(app): State<App>, Path(id): Path<String>, Query(q): Query<GitQ>) -> R<Json<crate::git::Diff>> {
    let dir = git_dir(&app, &id, &q.path).await?;
    Ok(Json(blocking(move || crate::git::show(&dir, &q.commit)).await?))
}

// ---------------- SSH 主机（ssh.rs） ----------------

async fn ssh_list(State(app): State<App>, caller: crate::actor::Actor) -> R<Json<Value>> {
    caller.require(crate::actor::Perm::WriteSession)?;
    let mcp = super::mcp::McpConfig::load(&app.store);
    // AI 助手能不能真用上“允许 AI 使用”的主机：MCP 接口要打开，SSH 工具也没被关掉
    Ok(Json(json!({
        "items": crate::ssh::views_for(&app.store, &caller),
        "ssh": crate::shells::which("ssh").is_some(),
        "ai": { "mcp": mcp.enabled, "ssh": !mcp.ssh_disabled },
    })))
}

async fn ssh_create(State(app): State<App>, caller: crate::actor::Actor, Json(mut req): Json<crate::ssh::HostInput>) -> R<impl IntoResponse> {
    caller.require(crate::actor::Perm::WriteSession)?;
    let scope = req.scope.unwrap_or(if caller.can(crate::actor::Perm::Manage) { crate::ssh::Scope::Team } else { crate::ssh::Scope::Personal });
    if !crate::ssh::SshHost::can_create(&caller, scope) {
        return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "admin"));
    }
    req.scope = Some(scope);
    if let Some(ref mut j) = req.jump_new {
        let jscope = j.scope.unwrap_or(scope);
        if !crate::ssh::SshHost::can_create(&caller, jscope) {
            return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "admin"));
        }
        j.scope = Some(jscope);
    }
    if !req.jump.trim().is_empty() {
        let jh = crate::ssh::list(&app.store).into_iter().find(|h| h.id == req.jump.trim()).ok_or_else(|| LocalError::invalid("jump", "jump_missing"))?;
        if !jh.usable_by(&caller) {
            return Err(LocalError::invalid("jump", "jump_missing"));
        }
    }
    let h = crate::ssh::save_for(&app.store, &app.paths.home, None, req, Some(caller.user_id()))?;
    Ok((StatusCode::CREATED, Json(h)))
}

async fn ssh_update(State(app): State<App>, caller: crate::actor::Actor, Path(id): Path<String>, Json(mut req): Json<crate::ssh::HostInput>) -> R<Json<crate::ssh::Saved>> {
    caller.require(crate::actor::Perm::WriteSession)?;
    let existing = crate::ssh::list(&app.store).into_iter().find(|h| h.id == id).filter(|h| h.visible_to(&caller)).ok_or_else(LocalError::not_found)?;
    if !existing.editable_by(&caller) {
        return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "ssh"));
    }
    let scope = req.scope.unwrap_or(existing.scope);
    if !crate::ssh::SshHost::can_create(&caller, scope) {
        return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "admin"));
    }
    req.scope = Some(scope);
    if let Some(ref mut j) = req.jump_new {
        let jscope = j.scope.unwrap_or(scope);
        if !crate::ssh::SshHost::can_create(&caller, jscope) {
            return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "admin"));
        }
        j.scope = Some(jscope);
    }
    if !req.jump.trim().is_empty() {
        let jh = crate::ssh::list(&app.store).into_iter().find(|h| h.id == req.jump.trim()).ok_or_else(|| LocalError::invalid("jump", "jump_missing"))?;
        if !jh.usable_by(&caller) {
            return Err(LocalError::invalid("jump", "jump_missing"));
        }
    }
    Ok(Json(crate::ssh::save_for(&app.store, &app.paths.home, Some(&id), req, Some(caller.user_id()))?))
}

// ---------------- SSH 主机：从另一台电脑导入（ssh_transfer.rs，docs/SSH_TRANSFER.md） ----------------

/// 旧电脑这边给新电脑调的接口：只接受经 WebRTC 的请求，中转 HTTP 回退（中转看得到内容）一律拒绝。
fn rtc_only(access: &Access) -> R<()> {
    match access {
        Access::Rtc { .. } => Ok(()),
        _ => Err(LocalError::new("SSH_TRANSFER_NEED_RTC")),
    }
}

/// 确认 / 拒绝导出：本机界面总可以；经 WebRTC 的远程会话要这台电脑打开了“允许远程确认”。返回是不是远程。
fn approver(app: &App, access: &Access) -> R<bool> {
    match access {
        Access::Local => Ok(false),
        Access::Rtc { .. } if xfer::Config::load(&app.store).allow_remote_approve => Ok(true),
        Access::Rtc { .. } => Err(LocalError::new("SSH_TRANSFER_LOCAL_APPROVE")),
        Access::Remote { .. } => Err(LocalError::new("SSH_TRANSFER_NEED_RTC")),
    }
}

/// 新电脑这边要连另一台电脑：“只看本机”时不连。
fn can_dial(app: &App) -> R<()> {
    require_remote(app)?;
    if local_only(app) {
        return Err(LocalError::new("SSH_TRANSFER_LOCAL_ONLY"));
    }
    Ok(())
}

async fn xfer_list(State(app): State<App>, Extension(access): Extension<Access>) -> R<Json<Value>> {
    rtc_only(&access)?;
    require_remote(&app)?;
    Ok(Json(xfer::list(&app).await?))
}

async fn xfer_start(State(app): State<App>, Extension(access): Extension<Access>, Json(req): Json<xfer::StartReq>) -> R<Json<xfer::StartResp>> {
    rtc_only(&access)?;
    require_remote(&app)?;
    Ok(Json(xfer::start(&app, req).await?))
}

async fn xfer_reveal(State(app): State<App>, Extension(access): Extension<Access>, Json(req): Json<xfer::RevealReq>) -> R<StatusCode> {
    rtc_only(&access)?;
    xfer::reveal(&app, req)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn xfer_fetch(State(app): State<App>, Extension(access): Extension<Access>, Json(req): Json<xfer::IdReq>) -> R<Json<xfer::FetchResp>> {
    rtc_only(&access)?;
    Ok(Json(xfer::fetch(&app, req)))
}

async fn xfer_cancel(State(app): State<App>, Extension(access): Extension<Access>, Json(req): Json<xfer::IdReq>) -> R<StatusCode> {
    rtc_only(&access)?;
    xfer::cancel_export(&app, req).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn xfer_pending(State(app): State<App>, Extension(access): Extension<Access>) -> R<Json<Value>> {
    // 这条横幅每个页面都轮询：这次访问没资格确认（远程会话、没开远程确认）时照常回 200，用 `blocked` 说明原因，
    // 不回 400——否则浏览器控制台一直刷错误。不给列表，也不给最近一次导出。
    let remote = match approver(&app, &access) {
        Ok(r) => r,
        Err(e) => return Ok(Json(json!({ "items": [], "last_export": null, "blocked": e.code }))),
    };
    let mut v = xfer::pending(&app);
    v["remote"] = remote.into();
    Ok(Json(v))
}

#[derive(Deserialize)]
struct ApproveReq {
    code: String,
    #[serde(default)]
    email_code: Option<String>,
}

async fn xfer_approve(State(app): State<App>, Extension(access): Extension<Access>, Path(id): Path<String>, Json(req): Json<ApproveReq>) -> R<Json<Value>> {
    let remote = approver(&app, &access)?;
    Ok(Json(xfer::approve(&app, &id, &req.code, req.email_code.as_deref(), remote).await?))
}

async fn xfer_reject(State(app): State<App>, Extension(access): Extension<Access>, Path(id): Path<String>) -> R<StatusCode> {
    approver(&app, &access)?;
    xfer::reject(&app, &id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn xfer_email_code(State(app): State<App>, Extension(access): Extension<Access>, Path(id): Path<String>) -> R<StatusCode> {
    if !approver(&app, &access)? {
        // 本机确认不需要邮箱验证码
        return Err(LocalError::new("SSH_TRANSFER_STATE"));
    }
    xfer::email_code(&app, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn xfer_settings(State(app): State<App>) -> Json<xfer::Config> {
    Json(xfer::Config::load(&app.store))
}

/// “允许远程确认 SSH 导出”只能在这台电脑的本机界面打开，远程会话打不开它（§4.3）。
async fn put_xfer_settings(State(app): State<App>, Extension(access): Extension<Access>, Json(req): Json<xfer::Config>) -> R<Json<xfer::Config>> {
    require_local(&access)?;
    req.save(&app.store)?;
    Ok(Json(req))
}

async fn xfer_log(State(app): State<App>) -> Json<Value> {
    Json(json!({ "items": xfer::log(&app.store) }))
}

async fn import_sources(State(app): State<App>) -> R<Json<Value>> {
    can_dial(&app)?;
    Ok(Json(xfer::sources(&app).await?))
}

#[derive(Deserialize)]
struct ImportFrom {
    from: String,
}

async fn import_hosts(State(app): State<App>, Json(req): Json<ImportFrom>) -> R<Json<Value>> {
    can_dial(&app)?;
    Ok(Json(xfer::remote_hosts(&app, &req.from).await?))
}

async fn import_start(State(app): State<App>, Json(req): Json<xfer::ImportReq>) -> R<Json<Value>> {
    can_dial(&app)?;
    Ok(Json(xfer::begin(&app, req).await?))
}

async fn import_view(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    xfer::view(&app, &id).map(Json).ok_or_else(LocalError::not_found)
}

async fn import_cancel(State(app): State<App>, Path(id): Path<String>) -> R<StatusCode> {
    xfer::cancel_import(&app, &id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// 这台电脑 `~/.ssh` 里的私钥文件（路径），添加主机时快捷选择。
async fn ssh_keys() -> Json<Value> {
    Json(json!({ "items": tokio::task::spawn_blocking(crate::ssh::local_keys).await.unwrap_or_default() }))
}

#[derive(serde::Deserialize)]
struct KeyInfoReq {
    /// 这台电脑上的私钥文件
    #[serde(default)]
    path: Option<String>,
    /// 浏览器里选的 / 粘贴的私钥内容
    #[serde(default)]
    text: Option<String>,
    /// 已保存主机上传的私钥
    #[serde(default)]
    host: Option<String>,
}

/// `POST /api/ssh/keys/info`：私钥的脱敏概况（算法、指纹、首尾几个字符），让用户确认选对了钥匙。
async fn ssh_key_info(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<KeyInfoReq>) -> R<Json<crate::ssh::KeyInfo>> {
    caller.require(crate::actor::Perm::WriteSession)?;
    if let Some(ref id) = req.host {
        let ok = crate::ssh::list(&app.store).into_iter().find(|h| &h.id == id).is_some_and(|h| h.visible_to(&caller));
        if !ok {
            return Err(LocalError::not_found());
        }
    }
    let info = tokio::task::spawn_blocking(move || match (req.path, req.text, req.host) {
        (_, Some(text), _) => crate::ssh::key_info(&text),
        (_, _, Some(id)) => crate::ssh::stored_key_info(&app.store, &app.paths.home, &id),
        (Some(path), _, _) => crate::ssh::key_info_at(&path),
        _ => Err(LocalError::invalid("key_path", "required")),
    })
    .await
    .map_err(|e| LocalError::from(anyhow::anyhow!(e)))??;
    Ok(Json(info))
}

/// `GET /api/ssh/keys/system`：“系统密钥”登录时 ssh 会用的钥匙（ssh-agent 里的和 `~/.ssh` 的默认私钥），脱敏显示。
async fn ssh_system_keys() -> Json<crate::ssh::SystemKeys> {
    Json(tokio::task::spawn_blocking(crate::ssh::system_keys).await.unwrap_or(crate::ssh::SystemKeys { agent: None, files: Vec::new() }))
}

async fn ssh_delete(State(app): State<App>, caller: crate::actor::Actor, Path(id): Path<String>) -> R<StatusCode> {
    caller.require(crate::actor::Perm::WriteSession)?;
    let existing = crate::ssh::list(&app.store).into_iter().find(|h| h.id == id).filter(|h| h.visible_to(&caller)).ok_or_else(LocalError::not_found)?;
    if !existing.deletable_by(&caller) {
        return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "ssh"));
    }
    crate::ssh::delete(&app.store, &id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// 在 shell 里运行 `looklook ssh <id>` 的那一行：程序路径按 shell 的写法加引号（Windows 路径常带空格）。
fn ssh_launch_line(exe: &str, id: &str, family: crate::shells::Family) -> String {
    use crate::shells::Family;
    let plain = !exe.chars().any(|c| c.is_whitespace() || "'\"$`&()|;<>".contains(c));
    match family {
        _ if plain => format!("{exe} ssh {id}"),
        Family::Pwsh => format!("& '{}' ssh {id}", exe.replace('\'', "''")),
        Family::Cmd => format!("\"{exe}\" ssh {id}"),
        _ => format!("'{}' ssh {id}", exe.replace('\'', "'\\''")),
    }
}

#[derive(Deserialize, Default)]
struct SshOpenQuery {
    /// 已经开着连这台的会话也再开一个新的
    #[serde(default)]
    new: bool,
}

/// 连这台主机的会话：`looklook ssh <id>` 那一行（[`ssh_launch_line`]）结尾是 ` ssh <id>`
pub fn ssh_host_of(launch: &str, command: &str) -> Option<String> {
    if launch != "custom" {
        return None;
    }
    let (head, id) = command.trim().rsplit_once(char::is_whitespace)?;
    (head.trim_end().ends_with(" ssh") && crate::history::valid_id(id)).then(|| id.to_string())
}

/// 打开 SSH 终端：这台主机已经有开着的会话就直接用它（不再每点一次开一个），`?new=true` 时再开一个。
/// 新开的：终端里的 shell 运行 `looklook ssh <id>`，ssh 退出后回到 shell（按 ↑ 回车即可重连）。
async fn ssh_open(State(app): State<App>, caller: crate::actor::Actor, Path(id): Path<String>, Query(q): Query<SshOpenQuery>) -> R<impl IntoResponse> {
    caller.require(crate::actor::Perm::WriteSession)?;
    let h = crate::ssh::list(&app.store).into_iter().find(|h| h.id == id && h.usable_by(&caller)).ok_or_else(LocalError::not_found)?;
    if !q.new {
        let open = app
            .instances
            .list()
            .await?
            .into_iter()
            .filter(|v| {
                v.running
                    && ssh_host_of(&v.row.launch, &v.row.command).as_deref() == Some(id.as_str())
                    && app.instances.created_by(&v.row.id).as_deref().unwrap_or(crate::actor::OWNER) == caller.user_id()
            })
            .max_by(|a, b| a.row.updated_at.cmp(&b.row.updated_at));
        if let Some(v) = open {
            return Ok((StatusCode::OK, Json(v)));
        }
    }
    // 稳定入口（Linux 的 bin/looklook）：命令留在终端里、shell 历史里，版本目录被清理后按 ↑ 回车也要能重连
    let exe = crate::versions::stable_exe(&app.paths.home).ok_or_else(|| LocalError::new("SSH_FAILED").with("detail", "exe"))?.display().to_string();
    let family = crate::shells::resolve("", &Settings::load(&app.store).default_shell)?.family;
    let input = Input {
        name: Some(format!("SSH · {}", h.name)),
        launch: Some("custom".into()),
        command: Some(ssh_launch_line(&exe, &h.id, family)),
        workdir: dirs::home_dir().map(|p| p.display().to_string()),
        created_by: Some(caller.user_id().to_string()),
        ..Default::default()
    };
    let v = app.instances.create(input).await?;
    let v = app.instances.start(&v.row.id).await?;
    Ok((StatusCode::CREATED, Json(v)))
}

/// 测试连接：在主机上运行一条无害的命令。结果（含卡在哪一步、失败原因和完整日志）放在应答里。
async fn ssh_test(State(app): State<App>, caller: crate::actor::Actor, Path(id): Path<String>) -> R<Json<crate::ssh::TestReport>> {
    caller.require(crate::actor::Perm::WriteSession)?;
    let h = crate::ssh::list(&app.store).into_iter().find(|h| h.id == id && h.usable_by(&caller)).ok_or_else(LocalError::not_found)?;
    Ok(Json(crate::ssh::test(app.store.clone(), app.paths.home.clone(), h).await?))
}

#[derive(Deserialize)]
struct SshDraftReq {
    /// 修改已有主机时它的 id（留空的密码、已上传的私钥沿用它的）
    #[serde(default)]
    id: Option<String>,
    host: crate::ssh::HostInput,
}

/// 添加 / 修改主机时，保存之前先测试表单里填的。
async fn ssh_test_draft(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<SshDraftReq>) -> R<Json<crate::ssh::TestReport>> {
    caller.require(crate::actor::Perm::WriteSession)?;
    let id = req.id.filter(|s| !s.is_empty());
    if let Some(ref existing_id) = id {
        let existing = crate::ssh::list(&app.store).into_iter().find(|h| &h.id == existing_id).filter(|h| h.visible_to(&caller)).ok_or_else(LocalError::not_found)?;
        if !existing.editable_by(&caller) {
            return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "ssh"));
        }
    }
    if !req.host.jump.trim().is_empty() {
        let jh = crate::ssh::list(&app.store).into_iter().find(|h| h.id == req.host.jump.trim()).ok_or_else(|| LocalError::invalid("jump", "jump_missing"))?;
        if !jh.usable_by(&caller) {
            return Err(LocalError::invalid("jump", "jump_missing"));
        }
    }
    Ok(Json(crate::ssh::test_draft(&app.store, &app.paths.home, id, req.host).await?))
}

#[derive(Deserialize)]
struct AllowAiReq {
    allow: bool,
}

async fn ssh_allow_ai(State(app): State<App>, caller: crate::actor::Actor, Path(id): Path<String>, Json(req): Json<AllowAiReq>) -> R<Json<crate::ssh::HostView>> {
    caller.require(crate::actor::Perm::WriteSession)?;
    Ok(Json(crate::ssh::set_allow_ai_for(&app.store, &id, req.allow, &caller)?))
}

// ---------------- 管理台“文件”页（不属于某个终端；多台电脑时按 X-LL-Device 发给选中的那台） ----------------

/// 禁止非主人角色通过文件接口访问看看自身数据目录（含 `looklook.db`、密钥、会话与令牌），
/// 防止普通成员读取 `members.secret` 伪造主人 Cookie 提权。
fn path_in_looklook_home(home: &std::path::Path, candidate: &std::path::Path) -> bool {
    let home_c = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    let mut cur = candidate.to_path_buf();
    let mut tail = Vec::new();
    while !cur.exists() {
        let Some(name) = cur.file_name() else { break };
        tail.push(name.to_os_string());
        if !cur.pop() {
            break;
        }
    }
    let mut resolved = cur.canonicalize().unwrap_or(cur);
    for seg in tail.into_iter().rev() {
        resolved.push(seg);
    }
    resolved == home_c || resolved.starts_with(&home_c)
}

fn deny_looklook_home(app: &App, caller: &crate::actor::Actor, raw: &str) -> R<()> {
    if caller.is_owner() {
        return Ok(());
    }
    let t = raw.trim();
    if t.is_empty() {
        return Ok(());
    }
    let p = if t == "~" {
        dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("/"))
    } else if let Some(rest) = t.strip_prefix("~/").or_else(|| t.strip_prefix("~\\")) {
        dirs::home_dir().unwrap_or_default().join(rest)
    } else {
        std::path::PathBuf::from(t)
    };
    if path_in_looklook_home(&app.paths.home, &p) {
        return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "looklook_home"));
    }
    Ok(())
}

async fn fs_download(State(app): State<App>, caller: crate::actor::Actor, Query(q): Query<PathQ>, headers: HeaderMap) -> R<Response> {
    deny_looklook_home(&app, &caller, &q.path)?;
    transfer::download(&q.path, &headers, q.inline == 1).await
}

/// 同 [`preview`]：只给几种位图类型，其余是加了 `sandbox` CSP 的纯文本。
async fn fs_preview(State(app): State<App>, caller: crate::actor::Actor, Query(q): Query<PathQ>) -> R<Response> {
    deny_looklook_home(&app, &caller, &q.path)?;
    transfer::preview(&q.path).await
}

/// 旧版 Office 预览用的转换器（office.rs）：状态 / 开始下载 / 取文件
async fn office_engine(State(app): State<App>) -> Json<Value> {
    Json(crate::office::status(&app.paths.home))
}

async fn office_engine_start(State(app): State<App>) -> Json<Value> {
    Json(crate::office::start(&app.paths.home, app.account.platform()))
}

async fn office_engine_file(State(app): State<App>, Path(file): Path<String>) -> R<Response> {
    crate::office::file(&app.paths.home, &file).await
}

#[derive(Deserialize)]
struct FsNameReq {
    /// mkdir：所在文件夹；rename / delete：要改的文件或文件夹
    path: String,
    #[serde(default)]
    name: String,
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> R<T> + Send + 'static) -> R<T> {
    tokio::task::spawn_blocking(f).await.map_err(|e| LocalError::from(anyhow::anyhow!(e)))?
}

async fn fs_mkdir(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<FsNameReq>) -> R<Json<Value>> {
    deny_looklook_home(&app, &caller, &req.path)?;
    let path = blocking(move || crate::fsops::mkdir(&req.path, &req.name)).await?;
    Ok(Json(json!({ "path": path })))
}

async fn fs_rename(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<FsNameReq>) -> R<Json<Value>> {
    deny_looklook_home(&app, &caller, &req.path)?;
    let path = blocking(move || crate::fsops::rename(&req.path, &req.name)).await?;
    Ok(Json(json!({ "path": path })))
}

async fn fs_delete(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<FsNameReq>) -> R<StatusCode> {
    deny_looklook_home(&app, &caller, &req.path)?;
    tracing::info!(path = %req.path, "管理台删除文件");
    blocking(move || crate::fsops::remove(&req.path)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct FsManyReq {
    paths: Vec<String>,
    /// move / copy：放进哪个文件夹
    #[serde(default)]
    dest: String,
}

#[derive(Serialize)]
struct FsDone {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
}

/// 一项一项做，每项各自成败（移动了一半出错时，已经移动的照样算数，界面按结果刷新）。
async fn fs_many(req: FsManyReq, f: fn(&str, &str) -> Result<String, LocalError>) -> R<Json<Value>> {
    let out = blocking(move || {
        Ok(req
            .paths
            .iter()
            .take(1000)
            .map(|p| match f(p, &req.dest) {
                Ok(to) => FsDone { path: p.clone(), to: Some(to), code: None },
                Err(e) => FsDone { path: p.clone(), to: None, code: Some(e.code) },
            })
            .collect::<Vec<_>>())
    })
    .await?;
    Ok(Json(json!({ "items": out })))
}

/// `POST /api/fs/move {paths, dest}`：移动到文件夹里，重名自动改名。
async fn fs_move(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<FsManyReq>) -> R<Json<Value>> {
    deny_looklook_home(&app, &caller, &req.dest)?;
    for p in &req.paths {
        deny_looklook_home(&app, &caller, p)?;
    }
    tracing::info!(n = req.paths.len(), dest = %req.dest, "管理台移动文件");
    fs_many(req, crate::fsops::move_into).await
}

/// `POST /api/fs/copy {paths, dest}`
async fn fs_copy(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<FsManyReq>) -> R<Json<Value>> {
    deny_looklook_home(&app, &caller, &req.dest)?;
    for p in &req.paths {
        deny_looklook_home(&app, &caller, p)?;
    }
    fs_many(req, crate::fsops::copy_into).await
}

fn trash_root(app: &App) -> std::path::PathBuf {
    app.paths.home.join("trash")
}

/// `POST /api/fs/trash {paths}`：放进回收站（7 天），返回能撤销的 id；放不进去的在 `failed` 里，界面改问永久删除。
async fn fs_trash(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<FsManyReq>) -> R<Json<crate::fsops::TrashOut>> {
    for p in &req.paths {
        deny_looklook_home(&app, &caller, p)?;
    }
    tracing::info!(n = req.paths.len(), "管理台删除文件（回收站）");
    let root = trash_root(&app);
    Ok(Json(blocking(move || Ok(crate::fsops::trash(&root, &req.paths))).await?))
}

#[derive(Deserialize)]
struct FsRestoreReq {
    ids: Vec<String>,
}

/// `POST /api/fs/restore {ids}`：撤销删除。
async fn fs_restore(State(app): State<App>, Json(req): Json<FsRestoreReq>) -> R<Json<Value>> {
    let root = trash_root(&app);
    let out = blocking(move || {
        Ok(req
            .ids
            .iter()
            .map(|id| match crate::fsops::restore(&root, id) {
                Ok(to) => FsDone { path: id.clone(), to: Some(to), code: None },
                Err(e) => FsDone { path: id.clone(), to: None, code: Some(e.code) },
            })
            .collect::<Vec<_>>())
    })
    .await?;
    Ok(Json(json!({ "items": out })))
}

#[derive(Deserialize)]
struct FsSearchQ {
    root: String,
    q: String,
    #[serde(default, deserialize_with = "de_flag")]
    hidden: bool,
}

/// `GET /api/fs/search?root=&q=&hidden=`：在文件夹里（含子文件夹）按名字找，遵守 .gitignore。
async fn fs_search(State(app): State<App>, caller: crate::actor::Actor, Query(q): Query<FsSearchQ>) -> R<Json<crate::fsops::Hits>> {
    deny_looklook_home(&app, &caller, &q.root)?;
    Ok(Json(blocking(move || crate::fsops::search(&q.root, &q.q, q.hidden)).await?))
}

#[derive(Deserialize)]
struct FsRecentReq {
    roots: Vec<String>,
    since_ms: i64,
}

/// `POST /api/fs/recent {roots, since_ms}`：这些项目里最近改过的文件（文件页“最近改动”）。
async fn fs_recent(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<FsRecentReq>) -> R<Json<crate::fsops::Hits>> {
    for r in &req.roots {
        deny_looklook_home(&app, &caller, r)?;
    }
    Ok(Json(blocking(move || Ok(crate::fsops::recent(&req.roots, req.since_ms))).await?))
}

#[derive(Deserialize)]
struct FsZipQ {
    /// JSON 数组：要打包的文件 / 文件夹
    p: String,
}

/// `GET /api/fs/zip?p=["/a","/b"]`：打成一个 zip 下载（先打进临时文件，有 Content-Length，下载进度准）。
async fn fs_zip(State(app): State<App>, caller: crate::actor::Actor, Query(q): Query<FsZipQ>) -> R<Response> {
    let paths: Vec<String> = serde_json::from_str(&q.p).map_err(|_| LocalError::invalid("p", "json_array"))?;
    for p in &paths {
        deny_looklook_home(&app, &caller, p)?;
    }
    let (f, name) = blocking(move || crate::fsops::zip(&paths)).await?;
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let body = axum::body::Body::from_stream(tokio_util::io::ReaderStream::new(tokio::fs::File::from_std(f)));
    let mut res = body.into_response();
    let h = res.headers_mut();
    use axum::http::{header, HeaderValue};
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    if let Ok(v) = transfer::content_disposition(&name).parse() {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(res)
}

#[derive(Deserialize)]
struct FsWriteReq {
    path: String,
    content: String,
    /// 打开时的修改时间；不带 = 覆盖
    #[serde(default)]
    if_mtime: Option<i64>,
    /// 读到时的编码、换行、BOM（/fs/read 给的），按原样写回；不带 = UTF-8、不改换行、无 BOM（旧页面）
    #[serde(default)]
    encoding: Option<String>,
    #[serde(default)]
    eol: Option<String>,
    #[serde(default)]
    bom: bool,
    /// 新建：已经有了报 FILE_EXISTS
    #[serde(default)]
    create: bool,
}

/// `POST /api/fs/write {path, content, if_mtime, encoding, eol, bom, create}`：保存编辑（≤ 4 MiB），返回新的修改时间。
async fn fs_write(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<FsWriteReq>) -> R<Json<Value>> {
    deny_looklook_home(&app, &caller, &req.path)?;
    tracing::info!(path = %req.path, create = req.create, "管理台保存文件");
    // 存好的字节数（按原编码存的不是 UTF-8 长度），预览拿来更新大小
    let (mtime, size) = blocking(move || {
        let m = crate::textfile::write(&req.path, &req.content, req.if_mtime, req.encoding.as_deref(), req.eol.as_deref(), req.bom, req.create)?;
        Ok((m, std::fs::metadata(&req.path).map(|x| x.len()).ok()))
    })
    .await?;
    Ok(Json(json!({ "mtime_ms": mtime, "size": size })))
}

#[derive(Deserialize)]
struct FsReadQ {
    path: String,
    #[serde(default)]
    offset: Option<u64>,
    #[serde(default)]
    line: Option<u64>,
    #[serde(default)]
    len: Option<u64>,
    #[serde(default)]
    encoding: Option<String>,
}

/// `GET /api/fs/read?path&offset|line&len&encoding`：文字文件的一段（转成 UTF-8，带原编码 / 换行 / BOM），见 textfile.rs
async fn fs_read(State(app): State<App>, caller: crate::actor::Actor, Query(q): Query<FsReadQ>) -> R<Json<crate::textfile::ReadOut>> {
    deny_looklook_home(&app, &caller, &q.path)?;
    Ok(Json(blocking(move || crate::textfile::read(&q.path, q.offset, q.line, q.len, q.encoding.as_deref())).await?))
}

/// `GET /api/fs/stat?path`：在不在、大小、修改时间（查看器看文件有没有被改过）
async fn fs_stat(State(app): State<App>, caller: crate::actor::Actor, Query(q): Query<PathQ>) -> R<Json<crate::textfile::Stat>> {
    deny_looklook_home(&app, &caller, &q.path)?;
    Ok(Json(blocking(move || crate::textfile::stat(&q.path)).await?))
}

#[derive(Deserialize)]
struct FsExistsReq {
    paths: Vec<String>,
    /// 相对路径按这个文件夹解析（会话的工作目录）
    #[serde(default)]
    base: Option<String>,
}

/// `POST /api/fs/exists {paths, base}`：对话里认出来的路径哪些真的存在（最多 200 个，只回答在不在、是不是文件夹）
async fn fs_exists(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<FsExistsReq>) -> R<Json<Value>> {
    if let Some(base) = req.base.as_deref() {
        deny_looklook_home(&app, &caller, base)?;
    }
    if !caller.is_owner() {
        let base_p = req.base.as_deref().map(std::path::PathBuf::from);
        for raw in req.paths.iter().take(200) {
            let p = std::path::Path::new(raw);
            let joined = if p.is_absolute() {
                p.to_path_buf()
            } else if let Some(b) = &base_p {
                b.join(p)
            } else {
                continue;
            };
            if path_in_looklook_home(&app.paths.home, &joined) {
                return Err(LocalError::new("ROLE_FORBIDDEN").with("perm", "looklook_home"));
            }
        }
    }
    Ok(Json(json!({ "items": blocking(move || Ok(crate::textfile::exists(&req.paths, req.base.as_deref()))).await? })))
}

#[derive(Deserialize)]
struct FsPathReq {
    path: String,
}

/// `POST /api/fs/site {path}`：HTML 预览用的只读静态目录（fsview.rs）
async fn fs_site_open(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<FsPathReq>) -> R<Json<Value>> {
    deny_looklook_home(&app, &caller, &req.path)?;
    Ok(Json(blocking(move || crate::fsview::site_open(&req.path)).await?))
}

async fn fs_site_file(Path((token, rest)): Path<(String, String)>) -> R<Response> {
    crate::fsview::site_file(&token, &rest).await
}

/// `POST /api/fs/reveal {path}`：在本机系统文件管理器中显示该文件（只允许本机回环请求）
async fn fs_reveal(peer: Option<Extension<Peer>>, Json(req): Json<FsPathReq>) -> R<Json<Value>> {
    if !peer.is_some_and(|Extension(p)| p == Peer::Local) {
        return Err(LocalError::new("NATIVE_TERM_HERE_ONLY"));
    }
    let path = req.path.trim().to_string();
    let p = std::path::PathBuf::from(&path);
    if path.is_empty() || !p.is_absolute() {
        return Err(LocalError::invalid("path", "absolute"));
    }
    tokio::task::spawn_blocking(move || {
        if !p.exists() {
            return Err(LocalError::not_found().with("path", p.display().to_string()));
        }
        if crate::util::reveal_in_file_manager(&p) {
            Ok(())
        } else {
            Err(LocalError::new("REVEAL_FAILED"))
        }
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct ThumbQ {
    path: String,
    #[serde(default)]
    size: u32,
}

/// `GET /api/fs/thumb?path&size=128|256`：图片 / 视频缩略图（JPEG），做不出来 404
async fn fs_thumb(State(app): State<App>, caller: crate::actor::Actor, Query(q): Query<ThumbQ>) -> R<Response> {
    deny_looklook_home(&app, &caller, &q.path)?;
    crate::fsview::thumb(&app.paths.home, &q.path, q.size).await
}

/// `GET /api/fs/archive?path`：压缩包里的文件
async fn fs_archive(State(app): State<App>, caller: crate::actor::Actor, Query(q): Query<PathQ>) -> R<Json<Value>> {
    deny_looklook_home(&app, &caller, &q.path)?;
    Ok(Json(blocking(move || crate::fsview::archive_list(&q.path)).await?))
}

#[derive(Deserialize)]
struct ArchiveReadQ {
    path: String,
    entry: String,
}

/// `GET /api/fs/archive/read?path&entry`：压缩包里的一个文件（原样字节，按扩展名给类型）
async fn fs_archive_read(State(app): State<App>, caller: crate::actor::Actor, Query(q): Query<ArchiveReadQ>) -> R<Response> {
    deny_looklook_home(&app, &caller, &q.path)?;
    let (name, bytes) = blocking(move || crate::fsview::archive_read(&q.path, &q.entry)).await?;
    let mime = transfer::media_type(&name).map(str::to_string).unwrap_or_else(|| mime_guess::from_path(&name).first_or_octet_stream().to_string());
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, mime),
            (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
            (axum::http::header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'".into()),
            (axum::http::header::CACHE_CONTROL, "no-store".into()),
        ],
        bytes,
    )
        .into_response())
}

/// `POST /api/fs/archive/extract {path}`：解压到旁边的新文件夹，返回 `{ path }`
async fn fs_archive_extract(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<FsPathReq>) -> R<Json<Value>> {
    deny_looklook_home(&app, &caller, &req.path)?;
    tracing::info!(path = %req.path, "管理台解压");
    let path = blocking(move || crate::fsview::archive_extract(&req.path)).await?;
    Ok(Json(json!({ "path": path })))
}

/// `GET /api/fs/head?path`：前 64 KiB 原样字节 + 猜出来的类型（十六进制查看）
async fn fs_head(State(app): State<App>, caller: crate::actor::Actor, Query(q): Query<PathQ>) -> R<Response> {
    deny_looklook_home(&app, &caller, &q.path)?;
    blocking(move || crate::fsview::head(&q.path)).await
}

#[derive(Deserialize)]
struct FsTailQ {
    path: String,
    #[serde(default)]
    from: u64,
}

/// `GET /api/fs/tail?path=&from=`：跟随日志，取 `from` 之后新增的内容。
async fn fs_tail(State(app): State<App>, caller: crate::actor::Actor, Query(q): Query<FsTailQ>) -> R<Json<crate::fsops::Tail>> {
    deny_looklook_home(&app, &caller, &q.path)?;
    Ok(Json(blocking(move || crate::fsops::tail(&q.path, q.from)).await?))
}

#[derive(Deserialize)]
struct FsUploadReq {
    dir: String,
    #[serde(default)]
    name: String,
    size: u64,
}

/// 上传到指定文件夹；之后的分块、完成、取消与终端上传相同（`/api/uploads/{uid}…`）。
async fn fs_upload(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<FsUploadReq>) -> R<impl IntoResponse> {
    deny_looklook_home(&app, &caller, &req.dir)?;
    let c = app.transfers.create_in_dir_for(&req.dir, &req.name, req.size, caller.user_id())?;
    Ok((StatusCode::CREATED, Json(c)))
}

/// 顶层位置。Windows 用 GetLogicalDrives 的位图列出盘符：不访问磁盘，没插卡的读卡器、断开的网络盘也不会卡住。
fn roots() -> Vec<String> {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetLogicalDrives() -> u32;
        }
        let mask = unsafe { GetLogicalDrives() };
        drive_roots(mask)
    }
    #[cfg(not(windows))]
    {
        vec!["/".into()]
    }
}

/// 盘符位图（bit 0 = A:）→ `["C:\\", "D:\\"]`
#[cfg_attr(not(windows), allow(dead_code))]
fn drive_roots(mask: u32) -> Vec<String> {
    (0..26u8).filter(|i| mask & (1 << i) != 0).map(|i| format!("{}:\\", (b'A' + i) as char)).collect()
}

/// 隐藏文件夹：各系统都认 `.` 开头；Windows 另看“隐藏/系统”属性（如用户目录里的
/// `Application Data`、`My Documents` 等兼容性链接，点进去必然拒绝访问）；macOS 另看 `chflags hidden`（如 `~/Library`）。
fn is_hidden(e: &std::fs::DirEntry, name: &str) -> bool {
    if name.starts_with('.') {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const HIDDEN: u32 = 0x2;
        const SYSTEM: u32 = 0x4;
        // DirEntry::metadata 不跟随链接，取的是链接本身的属性
        if e.metadata().is_ok_and(|m| m.file_attributes() & (HIDDEN | SYSTEM) != 0) {
            return true;
        }
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        const UF_HIDDEN: u32 = 0x8000;
        if e.metadata().is_ok_and(|m| m.st_flags() & UF_HIDDEN != 0) {
            return true;
        }
    }
    let _ = e;
    false
}

// ---------------- 线路（中转） ----------------

/// 可选的线路，以及从这台电脑到每条线路的延迟（并发测，最多几秒）。结果也交给后台测速，更新提示。
async fn list_relays(State(app): State<App>) -> R<Json<Value>> {
    let Some(c) = app.relay_watch.probe(app.direct.public_direct()).await? else {
        return Ok(Json(json!({ "items": [], "public_direct": true })));
    };
    app.relay_watch.record(c.clone());
    Ok(Json(json!({ "items": c.items, "preferred": c.preferred, "current": c.current, "auto": c.auto, "best": c.best })))
}

#[derive(Deserialize)]
struct RelayPreference {
    relay: Option<String>,
}

async fn set_relay(State(app): State<App>, Json(req): Json<RelayPreference>) -> R<Json<Value>> {
    let r = app.account.set_relay(req.relay, false).await?;
    app.relay_watch.changed();
    Ok(Json(json!({ "preferred": r.preferred, "current": r.current })))
}

/// 命令规则（docs/PLAN_2026-10-27.md §3.2）：所有电脑一份，跟着设置同步
async fn get_guard(State(app): State<App>) -> Json<Value> {
    let builtin: Vec<Value> = crate::guard::BUILTIN.iter().map(|(id, rule)| json!({ "id": id, "rule": rule })).collect();
    Json(json!({ "guard": crate::guard::load(&app.store), "builtin": builtin, "sync_enabled": crate::settings_sync::enabled(&app.store) }))
}

// ---------------- 常用任务模板（prompts.rs） ----------------

async fn get_prompts(State(app): State<App>) -> R<Json<Value>> {
    Ok(Json(crate::prompts::list(&app.store)?))
}

async fn create_prompt(State(app): State<App>, Json(i): Json<crate::prompts::Input>) -> R<Json<Value>> {
    crate::prompts::create(&app, i)?;
    get_prompts(State(app)).await
}

async fn update_prompt(State(app): State<App>, Path(id): Path<String>, Json(i): Json<crate::prompts::Input>) -> R<Json<Value>> {
    crate::prompts::update(&app, &id, i)?;
    get_prompts(State(app)).await
}

async fn delete_prompt(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    crate::prompts::delete(&app, &id)?;
    get_prompts(State(app)).await
}

#[derive(Deserialize)]
struct SeedReq {
    items: Vec<crate::prompts::Input>,
}

async fn seed_prompts(State(app): State<App>, Json(r): Json<SeedReq>) -> R<Json<Value>> {
    crate::prompts::seed(&app, r.items)?;
    get_prompts(State(app)).await
}

// ---------------- 使用提示看过没有（tips.rs） ----------------

async fn get_tips(State(app): State<App>) -> R<Json<Value>> {
    Ok(Json(crate::tips::list(&app.store)?))
}

#[derive(Deserialize)]
struct TipsReq {
    ids: Vec<String>,
    /// false = 取消看过
    #[serde(default = "yes")]
    seen: bool,
}

fn yes() -> bool {
    true
}

async fn mark_tips(State(app): State<App>, Json(r): Json<TipsReq>) -> R<Json<Value>> {
    if r.seen {
        crate::tips::mark(&app, &r.ids)?;
    } else {
        crate::tips::unmark(&app, &r.ids)?;
    }
    get_tips(State(app)).await
}

async fn reset_tips(State(app): State<App>) -> R<Json<Value>> {
    crate::tips::reset(&app)?;
    get_tips(State(app)).await
}

async fn put_guard(State(app): State<App>, Json(g): Json<crate::guard::Guard>) -> R<Json<Value>> {
    crate::guard::save(&app, &crate::guard::validate(g)?)?;
    Ok(get_guard(State(app)).await)
}

// ---------------- 设置 ----------------

// ---------------- 项目（会话页侧栏） ----------------
//
use crate::project_catalog::{catalog, Project, PROJECTS_KEY};
const PROJECTS_MAX: usize = 200;

#[derive(Debug, Serialize, Deserialize)]
struct Projects {
    items: Vec<Project>,
}

fn normalize_projects(items: Vec<Project>) -> R<Vec<Project>> {
    let mut out: Vec<Project> = vec![];
    for mut p in items {
        p.workdir = p.workdir.trim().to_string();
        if p.workdir.is_empty() || p.workdir.chars().count() > 1024 {
            return Err(LocalError::invalid("workdir", "invalid"));
        }
        if !matches!(p.launch.as_str(), "" | "shell" | "claude" | "codex" | "agy" | "custom") {
            p.launch.clear();
        }
        // 同一个文件夹只留第一条（最近用的排前面）
        if !out.iter().any(|q| q.workdir == p.workdir) {
            out.push(p);
        }
    }
    out.truncate(PROJECTS_MAX);
    Ok(out)
}

async fn get_projects(State(app): State<App>) -> R<Json<Projects>> {
    let items = blocking(move || Ok(catalog(&app.store)?)).await?;
    Ok(Json(Projects { items }))
}

#[derive(Deserialize)]
struct ProjectChange {
    items: Vec<Project>,
    #[serde(default)]
    if_items: Option<Vec<Project>>,
}

async fn put_projects(State(app): State<App>, Json(req): Json<ProjectChange>) -> R<Json<Projects>> {
    let mut items = normalize_projects(req.items)?;
    let current = app.store.get::<Vec<Project>>(PROJECTS_KEY)?.unwrap_or_default();
    if req.if_items.as_ref().is_some_and(|expected| expected != &current) {
        return Err(LocalError::new("CONFLICT"));
    }
    let mut ids = std::collections::HashSet::new();
    for p in &mut items {
        let old = current.iter().find(|q| q.workdir == p.workdir);
        if p.id.is_empty() {
            // Older clients omit identity when writing back the full list.
            if let Some(q) = old {
                p.id = q.id.clone();
                p.legacy = q.legacy;
            } else {
                p.id = uuid::Uuid::new_v4().simple().to_string();
                p.legacy = false;
            }
        } else if !current.iter().any(|q| q.id == p.id) || old.is_some_and(|q| q.id != p.id) {
            return Err(LocalError::new("CONFLICT"));
        }
        if !ids.insert(p.id.clone()) {
            return Err(LocalError::new("CONFLICT"));
        }
        if current.iter().any(|old| old.id == p.id && old.workdir != p.workdir) {
            crate::instances::require_workdir(&p.workdir)?;
            p.legacy = false;
        }
    }
    let encoded = serde_json::to_string(&items).map_err(anyhow::Error::from)?;
    let saved = app.store.tx(|tx| {
        use rusqlite::OptionalExtension;
        let raw: Option<String> = tx.query_row("SELECT value FROM kv WHERE key=?1", [PROJECTS_KEY], |r| r.get(0)).optional()?;
        if serde_json::from_str::<Vec<Project>>(raw.as_deref().unwrap_or("[]")).ok().as_ref() != Some(&current) {
            return Ok(false);
        }
        tx.execute("INSERT INTO kv(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                   rusqlite::params![PROJECTS_KEY, encoded])?;
        Ok(true)
    })?;
    if !saved { return Err(LocalError::new("CONFLICT")); }
    get_projects(State(app)).await
}

#[derive(Deserialize)]
struct RemotesReq {
    dirs: Vec<String>,
}

/// 供旧客户端查询仓库远程地址。新客户端不从远程地址推断项目身份。
/// 只读 `.git/config`；不是仓库、没有远程的不出现在结果里。
async fn git_remotes(Json(req): Json<RemotesReq>) -> R<Json<Value>> {
    if req.dirs.len() > PROJECTS_MAX * 2 {
        return Err(LocalError::invalid("dirs", "too_long"));
    }
    let map = blocking(move || {
        Ok(req
            .dirs
            .into_iter()
            .filter(|d| !d.trim().is_empty() && std::path::Path::new(d).is_absolute())
            .filter_map(|d| crate::git::remote(std::path::Path::new(&d)).map(|r| (d, r)))
            .collect::<std::collections::HashMap<String, String>>())
    })
    .await?;
    Ok(Json(json!({ "remotes": map })))
}

// ---------------- 以前的对话（history.rs） ----------------

/// 以前的对话。正开在某个看看会话里的标上 `instance_id`（界面上直接打开它，不再开第二个）：
/// 按这个会话接着的对话号，Claude Code 对话界面还按 hooks 记下的当前会话号。
async fn list_history(State(app): State<App>, Query(q): Query<crate::history::Query>) -> R<Json<Value>> {
    let items = crate::history::index::list(&app, q).await?;
    let marks = app.store.get::<HistoryMarks>(HISTORY_MARKS_KEY).ok().flatten().unwrap_or_default();
    Ok(Json(json!({ "items": items, "marks": marks, "persistent": app.instances.is_persistent() })))
}
#[derive(Deserialize)]
struct FoldersQuery {
    /// 每个文件夹带最近几个对话（最多 20）
    per: Option<usize>,
    /// `projects`：只要记着的项目和会话所在的文件夹（侧栏）；不给时是所有有过对话的文件夹（添加项目时挑）
    scope: Option<String>,
}

/// 以前的对话按文件夹分组：各工具的数量和最近几个。隐藏了的不算。
async fn history_folders(State(app): State<App>, Query(q): Query<FoldersQuery>) -> R<Json<Value>> {
    let marks = app.store.get::<HistoryMarks>(HISTORY_MARKS_KEY)?.unwrap_or_default();
    let conversations = crate::history::index::current(&app).await?;
    // 在截断每个项目的最近几项、去掉隐藏项之前记下已收录的实例。
    // 没有生成记录文件的对话仍可从实例打开，已隐藏或较旧的不会因此重新出现。
    let mut indexed = std::collections::HashSet::new();
    let mut unindexed = Vec::new();
    let mut project_dirs = None;
    if q.scope.as_deref() == Some("projects") {
        let views = app.instances.list().await?;
        let stored = app.store.get::<Vec<Project>>(PROJECTS_KEY)?.unwrap_or_default();
        let historical = app.store.with(|db| {
            let mut q = db.prepare("SELECT workdir FROM project_workspaces WHERE project_id IN
                (SELECT json_extract(j.value,'$.id') FROM kv k, json_each(k.value) j WHERE k.key='projects')")?;
            let rows = q.query_map([], |r| r.get::<_,String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })?;
        project_dirs = Some(stored.iter().map(|p| p.workdir.as_str()).chain(historical.iter().map(String::as_str)).chain(views.iter().map(|v| v.row.workdir.as_str()))
            .map(crate::history::dir_key).collect::<std::collections::HashSet<_>>());
        let threads: std::collections::HashSet<_> = conversations.iter().map(|c| (c.agent, c.id.as_str())).collect();
        for c in &conversations {
            if let Some(id) = &c.instance_id {
                indexed.insert(id.clone());
            }
        }
        for v in views {
            if !v.chat_ui || v.running || v.container.is_some() || indexed.contains(&v.row.id) {
                continue;
            }
            if crate::chat::binding(&app.store, &v.row.id).is_none_or(|b| !threads.contains(&(v.row.launch.as_str(), b.session_id.as_str()))) {
                unindexed.push(v.row.id);
            }
        }
    }
    let mut items = crate::history::group_folders(conversations.into_iter().filter(|c| {
        c.origin.is_none()
            && c.archived_at.is_none()
            && !marks.get(&format!("{}:{}", c.agent, c.id)).is_some_and(|m| m.hide)
    }), q.per.unwrap_or(5).min(20));
    if let Some(dirs) = project_dirs {
        items.retain(|f| dirs.contains(&crate::history::dir_key(&f.workdir)));
    }
    Ok(Json(json!({ "items": items, "persistent": app.instances.is_persistent(), "unindexed": unindexed })))
}

/// 以前的对话上的标记（收藏、隐藏），存在这台电脑上：`工具:会话号` → 标记。
const HISTORY_MARKS_KEY: &str = "history_marks";
type HistoryMarks = std::collections::BTreeMap<String, HistoryMark>;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HistoryMark {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    star: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    hide: bool,
}

#[derive(Deserialize)]
struct HistoryMarkReq {
    agent: String,
    id: String,
    star: Option<bool>,
    hide: Option<bool>,
}

async fn put_history_mark(State(app): State<App>, Json(req): Json<HistoryMarkReq>) -> R<Json<Value>> {
    if !crate::history::AGENTS.contains(&req.agent.as_str()) || !crate::history::valid_id(&req.id) {
        return Err(LocalError::invalid("id", "invalid"));
    }
    let mut marks = app.store.get::<HistoryMarks>(HISTORY_MARKS_KEY)?.unwrap_or_default();
    let key = format!("{}:{}", req.agent, req.id);
    let mut m = marks.remove(&key).unwrap_or_default();
    if let Some(v) = req.star {
        m.star = v;
    }
    if let Some(v) = req.hide {
        m.hide = v;
    }
    if m.star || m.hide {
        marks.insert(key, m);
    }
    // 只留最近的一些（不会无限变大）
    while marks.len() > 5000 {
        let first = marks.keys().next().cloned();
        if let Some(k) = first {
            marks.remove(&k);
        }
    }
    app.store.set(HISTORY_MARKS_KEY, &marks)?;
    Ok(Json(json!({ "marks": marks })))
}

// ---------------- Docker 容器（docker.rs） ----------------

/// 运行中的容器。没装 docker、docker 没在运行时返回空列表和原因（界面上提示）。
async fn docker_containers() -> Json<Value> {
    match crate::docker::list().await {
        Ok(items) => Json(json!({ "items": items })),
        Err(e) => Json(json!({ "items": [], "error": e.code })),
    }
}

/// `GET /api/docker/containers/{name}/fs?path=&hidden=`：容器里的子文件夹，字段同 `/fs/list`。
async fn docker_fs(Path(name): Path<String>, Query(q): Query<FsQ>) -> R<Json<crate::docker::DirList>> {
    Ok(Json(crate::docker::list_dirs(&name, &q.path, q.hidden).await?))
}

/// 容器里的默认用户、目录和装了的 AI 工具（开始页选了容器后显示）。
async fn docker_probe(Path(name): Path<String>) -> R<Json<crate::docker::Probe>> {
    Ok(Json(crate::docker::probe(&name).await?))
}

#[derive(Deserialize)]
struct PreviewQuery {
    #[serde(default)]
    full: bool,
}

async fn history_preview(State(app): State<App>, Path((agent, id)): Path<(String, String)>, Query(q): Query<PreviewQuery>) -> R<Json<Value>> {
    let (id, isolated) = if agent == "codex" && crate::history::valid_id(&id) {
        crate::history::index::target(&app, &agent, &id).await?.map(|t| (t.id, t.path)).unwrap_or((id, None))
    } else {
        (id, None)
    };
    let native = (agent == "claude").then(|| id.clone());
    let mut msgs = crate::history::preview_in(agent, id, q.full, isolated, crate::history::codex_homes_for(&app.paths.home))
        .await
        .ok_or_else(LocalError::not_found)?;
    if let Some(sid) = native {
        let cfg = app.translator.load_config();
        if cfg.enabled && cfg.display_mode != "original" {
            let instance = app.store.with(|db| db.query_row(
                "SELECT instance_id FROM conversation_index WHERE agent='claude' AND native_id=?",
                [&sid], |r| r.get::<_, String>(0))).ok();
            for m in &mut msgs {
                let localized = if m.role == "user" {
                    m.uuid.as_deref().and_then(|uuid| crate::history::original_prompt(&app.store, &sid, uuid))
                } else if let (Some(instance), Some(mid)) = (&instance, &m.message_id) {
                    app.translator.cached_display(instance, &format!("a:{mid}:0"), "assistant", &m.text, &cfg.user_lang)
                } else { None };
                if let Some(text) = localized.filter(|t| t != &m.text) {
                    m.localize(&text, q.full, cfg.display_mode == "bilingual");
                }
            }
        }
    }
    Ok(Json(json!({ "items": msgs })))
}

async fn get_settings(State(app): State<App>) -> Json<Settings> {
    Json(Settings::load(&app.store))
}

/// 只需带要改的字段，其余沿用现在的值（界面各处只发自己改的那几项，不会把别的电脑刚同步来的值用旧值盖回去）。
async fn put_settings(State(app): State<App>, Json(patch): Json<serde_json::Map<String, Value>>) -> R<Json<Settings>> {
    let mut cur = serde_json::to_value(Settings::load(&app.store)).map_err(anyhow::Error::from)?;
    if patch.contains_key("idle_stop_days") && !patch.contains_key("idle_stop_minutes") {
        cur["idle_stop_minutes"] = Value::Null;
    }
    if patch.contains_key("auto_update") && !patch.contains_key("update_mode") {
        cur["update_mode"] = Value::String(String::new());
    }
    for (k, v) in patch {
        if cur.get(&k).is_some() {
            cur[&k] = v;
        }
    }
    let s: Settings = serde_json::from_value(cur).map_err(|_| LocalError::invalid("settings", "format"))?;
    let s = s.normalized();
    crate::shells::validate(&s.default_shell)?;
    match std::fs::metadata(&s.default_workdir) {
        Ok(m) if m.is_dir() => {}
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(LocalError::new("WORKDIR_DENIED").with("path", s.default_workdir));
        }
        _ => return Err(LocalError::new("WORKDIR_NOT_FOUND").with("path", s.default_workdir)),
    }
    if app.account.save_settings(&s).await? {
        app.sync.poke();
    }
    app.metrics.egress.set_enabled(s.egress_ip_enabled);
    Ok(Json(s))
}

// ---------------- 设置在电脑之间同步（settings_sync.rs，docs/SETTINGS_SYNC.md） ----------------

async fn get_sync(State(app): State<App>) -> Json<Value> {
    Json(app.sync.view(&app).await)
}

#[derive(Deserialize)]
struct SyncReq {
    enabled: bool,
}

async fn put_sync(State(app): State<App>, Json(req): Json<SyncReq>) -> R<Json<Value>> {
    crate::settings_sync::set_enabled(&app.store, req.enabled)?;
    if req.enabled {
        app.sync.poke();
    }
    Ok(Json(app.sync.view(&app).await))
}

/// 另一台电脑来对账：只接受经 WebRTC 的请求，请求还要带那台电脑的设备签名（浏览器签不出来）。
async fn sync_exchange(State(app): State<App>, Extension(access): Extension<Access>, Json(req): Json<crate::settings_sync::ExchangeReq>) -> R<Json<crate::settings_sync::ExchangeResp>> {
    if !matches!(access, Access::Rtc { .. }) {
        return Err(LocalError::new("SYNC_NEED_RTC"));
    }
    require_remote(&app)?;
    Ok(Json(crate::settings_sync::exchange(&app, req).await?))
}

#[derive(Deserialize)]
struct DeviceName {
    name: String,
}

/// 只改电脑名称（远程打开时在电脑列表里改名用；为空 = 用主机名）。
async fn put_device_name(State(app): State<App>, Json(req): Json<DeviceName>) -> R<Json<Value>> {
    let s = Settings { device_name: req.name, ..Settings::load(&app.store) }.normalized();
    app.account.save_settings(&s).await?;
    Ok(Json(json!({ "name": s.device_name(), "custom": !s.device_name.is_empty() })))
}

// ---------------- 访问控制 ----------------

fn access_view(app: &App, peer: Option<Peer>) -> Value {
    let c = app.access();
    json!({
        "allow_lan": c.allow_lan,
        "allowed_ips": c.allowed_ips,
        // 白名单域名当前解析到的 IP（解析不出来是空列表）
        "resolved": app.resolved.view(&c),
        "code_enabled": c.code_enabled,
        "code": c.code,
        "open_host": c.open_host,
        "port": app.ui_addr.port(),
        "lan_ips": crate::gateway::access::own_lan_ips().into_iter().map(|ip| ip.to_string()).collect::<Vec<_>>(),
        "peer": peer,
        // Windows 防火墙放行说明里要用到程序的完整路径
        "exe": std::env::current_exe().ok().map(|p| p.display().to_string()),
    })
}

/// 访问控制：本机、局域网与远程打开都能查看和修改（远程已有账户登录保护，无头服务器也能直接配置）。
async fn get_access(State(app): State<App>, peer: Option<Extension<Peer>>) -> R<Json<Value>> {
    Ok(Json(access_view(&app, peer.map(|p| p.0))))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AccessReq {
    allow_lan: Option<bool>,
    /// 整个白名单（界面用）；命令行用 add_ip / remove_ip
    allowed_ips: Option<Vec<String>>,
    add_ip: Option<String>,
    remove_ip: Option<String>,
    code_enabled: Option<bool>,
    /// 换一个随机的新访问码
    new_code: bool,
    /// 自己设置访问码
    code: Option<String>,
    open_host: Option<String>,
}

async fn put_access(State(app): State<App>, peer: Option<Extension<Peer>>, Json(req): Json<AccessReq>) -> R<Json<Value>> {
    let mut c = app.access();
    let net = |s: &str| access::parse_entry(s).map(|e| access::format_entry(&e)).map_err(|rule| LocalError::invalid("allowed_ips", rule).with("value", s));
    if let Some(v) = req.allow_lan {
        c.allow_lan = v;
    }
    if let Some(list) = req.allowed_ips {
        c.allowed_ips = list.iter().map(|s| net(s)).collect::<Result<_, _>>()?;
    }
    if let Some(ip) = req.add_ip {
        c.allowed_ips.push(net(&ip)?);
    }
    if let Some(ip) = req.remove_ip {
        let target = net(&ip)?;
        c.allowed_ips.retain(|x| *x != target);
    }
    let mut seen = std::collections::HashSet::new();
    c.allowed_ips.retain(|x| seen.insert(x.clone()));
    if c.allowed_ips.len() > access::MAX_ALLOWED {
        return Err(LocalError::invalid("allowed_ips", "ip_too_many"));
    }
    if let Some(v) = req.code_enabled {
        c.code_enabled = v;
    }
    if req.new_code {
        c.code = access::generate_code();
    }
    if let Some(code) = req.code {
        access::check_custom_code(&code).map_err(|rule| LocalError::invalid("code", rule))?;
        c.code = code.trim().to_string();
    }
    if let Some(h) = req.open_host {
        let parsed = crate::settings::parse_open_host(&h).map_err(|rule| LocalError::invalid("open_host", rule))?;
        c.open_host = if h.trim().is_empty() { String::new() } else { parsed.to_string() };
    }
    c.save(&app.store)?;
    let lan_changed = c.allow_lan != app.access().allow_lan;
    let domains_changed = !c.domains().eq(app.access().domains());
    *app.access.write().unwrap_or_else(|e| e.into_inner()) = c;
    let _ = app.write_open_file();
    if domains_changed {
        // 马上解析新加的域名，界面能直接看到它解析到哪个 IP
        app.resolved.refresh(&app.access()).await;
    }
    if lan_changed {
        app.account.wake();
    }
    Ok(Json(access_view(&app, peer.map(|p| p.0))))
}

// ---------------- 公网 HTTPS 直连与统一连接加速 ----------------

fn public_https_view(app: &App) -> Value {
    let st = app.direct.status();
    let cfg = app.access();
    json!({
        "enabled": app.direct.config().enabled,
        "status": st,
        "logins": app.direct.logins(),
        "port": app.ui_addr.port(),
        "tos_url": crate::direct_tls::TOS_URL,
        // 访问码不到 12 位不能用于公网（没登录时只能用访问码打开）
        "code_ok": crate::direct_tls::public_code_ok(&cfg),
        "code": cfg.code,
        "logged_in": app.account.session().is_some(),
        "public_v4": crate::rtc::net::current().public_v4,
    })
}

/// 公网 HTTPS 直连：本机、局域网与远程打开都能查看和修改（远程已有账户登录保护，无头服务器也能直接配置）。
async fn get_public_https(State(app): State<App>) -> R<Json<Value>> {
    Ok(Json(public_https_view(&app)))
}

#[derive(Deserialize)]
struct PublicHttpsReq {
    enabled: bool,
}

async fn put_public_https(State(app): State<App>, Json(req): Json<PublicHttpsReq>) -> R<Json<Value>> {
    app.direct.set_enabled(req.enabled)?;
    app.account.wake();
    Ok(Json(public_https_view(&app)))
}

fn connection_view(app: &App, peer: Option<Peer>) -> Value {
    let acc = app.access();
    let dir = app.direct.config();
    let net = crate::rtc::net::NetConfig::load(&app.store);
    json!({
        "port": app.ui_addr.port(),
        "custom_port": crate::listen::custom_port(&app.store),
        "listen_override": crate::listen::is_explicit(),
        "allow_lan": acc.allow_lan,
        "in_container": crate::gateway::access::in_container(),
        "lan_ips": crate::gateway::access::own_lan_ips().into_iter().map(|ip| ip.to_string()).collect::<Vec<_>>(),
        "public_direct": dir.enabled,
        "custom_urls": dir.custom_urls,
        "trust_forwarded": dir.trust_forwarded,
        "tls_cert_path": dir.tls_cert_path,
        "tls_key_path": dir.tls_key_path,
        "tls_certs": app.direct.custom_cert_views(),
        "direct_status": app.direct.status(),
        "endpoints": app.direct.endpoints(&acc),
        "logins": app.direct.logins(),
        "tos_url": crate::direct_tls::TOS_URL,
        "code": acc.code,
        "code_ok": crate::direct_tls::public_code_ok(&acc),
        "code_enabled": acc.code_enabled,
        "allowed_ips": acc.allowed_ips,
        "resolved": app.resolved.view(&acc),
        "open_host": acc.open_host,
        "net": crate::rtc::net::view(&net),
        "logged_in": app.account.session().is_some(),
        "peer": peer,
        "exe": std::env::current_exe().ok().map(|p| p.display().to_string()),
    })
}

async fn get_connection(State(app): State<App>, peer: Option<Extension<Peer>>) -> R<Json<Value>> {
    Ok(Json(connection_view(&app, peer.map(|p| p.0))))
}

fn deser_opt_opt_i64<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<i64>>, D::Error> {
    Option::<i64>::deserialize(d).map(Some)
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ConnectionReq {
    allow_lan: Option<bool>,
    public_direct: Option<bool>,
    custom_urls: Option<Vec<String>>,
    trust_forwarded: Option<Vec<String>>,
    tls_cert_path: Option<String>,
    tls_key_path: Option<String>,
    tls_certs: Option<Vec<crate::direct_tls::TlsCertPair>>,
    /// 自定义监听端口：`null` 或 `0` 恢复自动分配，`1..=65535` 固定端口（重启客户端后生效）
    #[serde(default, deserialize_with = "deser_opt_opt_i64")]
    custom_port: Option<Option<i64>>,
}

async fn put_connection(State(app): State<App>, peer: Option<Extension<Peer>>, Json(req): Json<ConnectionReq>) -> R<Json<Value>> {
    if let Some(cp) = req.custom_port {
        match cp {
            None | Some(0) => {
                crate::listen::set_custom_port(&app.store, None)?;
            }
            Some(n) if (1..=65535).contains(&n) => {
                let p = n as u16;
                if p != app.ui_addr.port() {
                    crate::listen::check_available(p).await.map_err(|rule| LocalError::invalid("listen_port", rule))?;
                }
                crate::listen::set_custom_port(&app.store, Some(p))?;
            }
            Some(_) => return Err(LocalError::invalid("listen_port", "port")),
        }
    }
    if let Some(allow_lan) = req.allow_lan {
        let mut c = app.access();
        if c.allow_lan != allow_lan {
            c.allow_lan = allow_lan;
            c.save(&app.store)?;
            *app.access.write().unwrap_or_else(|e| e.into_inner()) = c;
        }
    }
    if let Some(urls) = req.custom_urls {
        app.direct.set_custom_urls(&urls).map_err(|(rule, val)| {
            let e = LocalError::invalid("custom_urls", rule);
            if val.is_empty() { e } else { e.with("value", val) }
        })?;
    }
    if let Some(tf) = req.trust_forwarded {
        app.direct.set_trust_forwarded(&tf).map_err(|(rule, val)| {
            let e = LocalError::invalid("trust_forwarded", rule);
            if val.is_empty() { e } else { e.with("value", val) }
        })?;
    }
    if let Some(certs) = req.tls_certs {
        app.direct.set_custom_tls_list(&certs).map_err(|rule| LocalError::invalid("tls_cert", rule))?;
    } else if req.tls_cert_path.is_some() || req.tls_key_path.is_some() {
        let cur = app.direct.config();
        let cp = req.tls_cert_path.as_deref().unwrap_or(&cur.tls_cert_path);
        let kp = req.tls_key_path.as_deref().unwrap_or(&cur.tls_key_path);
        app.direct.set_custom_tls(cp, kp).map_err(|rule| LocalError::invalid("tls_cert", rule))?;
    }
    if let Some(on) = req.public_direct {
        app.direct.set_enabled(on)?;
    }
    app.account.wake();
    Ok(Json(connection_view(&app, peer.map(|p| p.0))))
}

#[derive(Deserialize)]
struct ConnectionTestReq {
    url: String,
}

async fn post_connection_test(State(app): State<App>, Json(req): Json<ConnectionTestReq>) -> R<Json<Value>> {
    let res = app.direct.probe_url(&req.url).await;
    Ok(Json(serde_json::to_value(res).unwrap_or_default()))
}

// ---------------- AI 助手接入（MCP） ----------------

/// 远程打开（有两步验证兜着）也能看令牌、换令牌、装进 AI 助手，和本机一样。
async fn mcp_view(app: &App) -> Value {
    let c = super::mcp::McpConfig::load(&app.store);
    let url = super::mcp::endpoint(app);
    let agents = crate::agents::status(app.instances.shell(), &url, &c.token).await;
    json!({ "enabled": c.enabled, "ssh": !c.ssh_disabled, "token": c.token, "url": url, "agents": agents, "tools": super::mcp::tool_names() })
}

async fn get_mcp(State(app): State<App>) -> R<Json<Value>> {
    Ok(Json(mcp_view(&app).await))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct McpReq {
    enabled: Option<bool>,
    /// 让 AI 助手使用 SSH 主机（`list_ssh_hosts`、`ssh_run`）
    ssh: Option<bool>,
    /// 换一个新令牌；已经装好的助手配置一并更新
    rotate: bool,
}

async fn put_mcp(State(app): State<App>, Json(req): Json<McpReq>) -> R<Json<Value>> {
    let mut c = super::mcp::McpConfig::load(&app.store);
    let old = c.token.clone();
    if let Some(v) = req.enabled {
        c.enabled = v;
    }
    if let Some(v) = req.ssh {
        c.ssh_disabled = !v;
    }
    if req.rotate || (c.enabled && c.token.is_empty()) {
        c.token = super::mcp::generate_token();
    }
    c.save(&app.store)?;
    if c.token != old && !old.is_empty() {
        // 原来装好的（地址对、令牌是旧的）跟着换；装过但本来就是旧配置的不动，界面会提示重装
        let url = super::mcp::endpoint(&app);
        for st in crate::agents::status(app.instances.shell(), &url, &old).await {
            if st.mcp == "ok" {
                let agent = crate::agents::Agent::parse(st.agent).expect("agent id");
                if let Err(e) = crate::agents::refresh(agent, app.instances.shell(), &url, &c.token).await {
                    tracing::warn!(agent = st.agent, code = %e.code, "换令牌后更新 AI 助手配置失败");
                }
            }
        }
    }
    Ok(Json(mcp_view(&app).await))
}

#[derive(Deserialize)]
struct AgentReq {
    agent: String,
}

async fn mcp_install(State(app): State<App>, Json(req): Json<AgentReq>) -> R<Json<Value>> {
    let agent = crate::agents::Agent::parse(&req.agent).ok_or_else(|| LocalError::invalid("agent", "enum"))?;
    let c = super::mcp::McpConfig::load(&app.store);
    if !c.enabled || c.token.is_empty() {
        return Err(LocalError::new("MCP_DISABLED"));
    }
    crate::agents::install(agent, app.instances.shell(), &super::mcp::endpoint(&app), &c.token).await?;
    Ok(Json(mcp_view(&app).await))
}

async fn mcp_uninstall(State(app): State<App>, Json(req): Json<AgentReq>) -> R<Json<Value>> {
    let agent = crate::agents::Agent::parse(&req.agent).ok_or_else(|| LocalError::invalid("agent", "enum"))?;
    crate::agents::uninstall(agent, app.instances.shell()).await?;
    Ok(Json(mcp_view(&app).await))
}

// ---------------- 技能管理 ----------------

#[derive(Deserialize, Default)]
struct SkillsQuery {
    /// 对话页的 /skills：带上这个会话项目里的技能
    #[serde(default)]
    instance: Option<String>,
    /// 项目页：带上这个项目的置顶技能与项目内技能
    #[serde(default)]
    project: Option<String>,
}

/// `?instance=` 或 `?project=` 对应的项目目录
fn skills_project(app: &App, q: &SkillsQuery) -> Option<std::path::PathBuf> {
    if let Some(id) = q.instance.as_deref() {
        return app.store.instance(id).ok().flatten().map(|r| std::path::PathBuf::from(r.workdir)).filter(|p| p.is_dir());
    }
    q.project.as_deref().map(str::trim).filter(|p| !p.is_empty()).map(std::path::PathBuf::from).filter(|p| p.is_dir())
}

async fn skills_list(State(app): State<App>, Query(q): Query<SkillsQuery>) -> Json<Value> {
    let project = skills_project(&app, &q);
    let items = crate::skills::list(app.paths.home.clone(), project.clone()).await;
    let project_key = q.project.as_deref().or_else(|| project.as_deref().and_then(|p| p.to_str())).unwrap_or("");
    let project_pins = if project_key.is_empty() { vec![] } else { crate::skills::project_pins(&app.store, project_key) };
    let all_pins = crate::skills::all_project_pins(&app.store);
    Json(json!({ "items": items, "project_pins": project_pins, "all_project_pins": all_pins }))
}

async fn skills_detail(State(app): State<App>, Path((root, name)): Path<(String, String)>, Query(q): Query<SkillsQuery>) -> R<Json<crate::skills::Detail>> {
    let project = skills_project(&app, &q);
    Ok(Json(crate::skills::detail(app.paths.home.clone(), root, name, project).await?))
}

/// 返回回收站里的条目名（撤销时带回来）
async fn skills_delete(State(app): State<App>, Path((root, name)): Path<(String, String)>) -> R<Json<Value>> {
    let trash = crate::skills::delete(app.paths.home.clone(), root, name).await?;
    Ok(Json(json!({ "trash": trash })))
}

#[derive(Deserialize)]
struct SkillShareReq {
    name: String,
    #[serde(default)]
    project: Option<String>,
}

/// `POST /api/skills/share`：把技能复制到团队共享目录（成员及以上）
async fn skills_share(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<SkillShareReq>) -> R<Json<Value>> {
    caller.require(crate::actor::Perm::WriteSession)?;
    let project = req.project.as_deref().map(std::path::PathBuf::from).filter(|p| p.is_dir());
    let item = crate::skills::share(app.paths.home.clone(), req.name, caller.user_id().to_string(), project).await?;
    Ok(Json(json!({ "item": item })))
}

/// `DELETE /api/skills/team/{name}`：删除团队技能（管理员或原分享者）
async fn skills_team_delete(State(app): State<App>, caller: crate::actor::Actor, Path(name): Path<String>) -> R<StatusCode> {
    crate::skills::delete_team(app.paths.home.clone(), name, caller.user_id().to_string(), caller.can(crate::actor::Perm::Manage)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct SkillPinsReq {
    project: String,
    #[serde(default)]
    skills: Vec<String>,
}

/// `PUT /api/skills/project-pins`：设置某项目顶部的置顶快捷技能（成员及以上）
async fn skills_project_pins_put(State(app): State<App>, caller: crate::actor::Actor, Json(req): Json<SkillPinsReq>) -> R<Json<Value>> {
    caller.require(crate::actor::Perm::WriteSession)?;
    let skills = crate::skills::set_project_pins(&app.store, &req.project, req.skills)?;
    Ok(Json(json!({ "project": crate::actor::project_key(&req.project), "skills": skills })))
}

#[derive(Deserialize)]
struct SkillRestoreReq {
    trash: String,
}

async fn skills_restore(State(app): State<App>, Json(req): Json<SkillRestoreReq>) -> R<Json<Value>> {
    crate::skills::restore(app.paths.home.clone(), req.trash).await?;
    Ok(Json(json!({ "ok": true })))
}

// ---------------- shell ----------------

/// 本机可用的 shell 与“自动”会选中的那个（新建终端、设置里选 shell 用）。
async fn get_shells(State(app): State<App>) -> Json<Value> {
    let default = Settings::load(&app.store).default_shell;
    let (items, auto) = tokio::task::spawn_blocking(|| (crate::shells::available(), crate::shells::auto())).await.unwrap_or_default();
    Json(json!({ "items": items, "auto": auto, "default": default, "os": std::env::consts::OS }))
}

// ---------------- AI 工具 ----------------

async fn get_tools(State(app): State<App>) -> Json<Value> {
    let mut d = tools::detect(app.instances.shell()).await;
    // 不在 PATH 里的 Claude Code（官方安装脚本的位置、Claude 桌面版自带的）
    if d.claude.is_none() {
        d.claude = crate::agents::claude_fallback();
    }
    // 新版能自己装 Node.js：界面上没有 npm 也给“安装”按钮（旧版客户端没有这一项）
    Json(json!({ "tools": d, "can_install_node": true }))
}

#[derive(Deserialize)]
struct InstallReq {
    tool: String,
    #[serde(default)]
    lang: String,
}

/// 在后台用官方方式装（不建终端）；界面用 `GET /tools/install/{tool}` 看进度。
async fn install_tool(State(app): State<App>, Json(req): Json<InstallReq>) -> R<impl IntoResponse> {
    let job = tools::start_install(app.instances.shell(), &req.tool, &req.lang).ok_or_else(|| LocalError::invalid("tool", "invalid"))?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

async fn install_job(Path(tool): Path<String>) -> R<Json<tools::Job>> {
    tools::job(&tool).map(Json).ok_or_else(LocalError::not_found)
}

// ---------------- AI 工具更新（agent_update.rs） ----------------

/// AI 助手页顶部 5 张导航卡片的轻量汇总（1 个请求替代前端并发 8 个请求，不跑 shell/MCP 探测）
async fn ai_summary(State(app): State<App>) -> Json<Value> {
    let claude = crate::claude_profiles::list(&app.store).len();
    let codex = crate::codex_profiles::list(&app.store).len();
    let agy = crate::agy_profiles::list(&app.store).len();

    let feishu_bound = false;
    let notify_status = app.notify.status();
    let hooks = crate::notify::load_hooks(&app.store).len();

    let mcp_enabled = super::mcp::McpConfig::load(&app.store).enabled;
    let pet_enabled = crate::pets::PetSettings::load(&app.store).enabled;

    let home_pets = app.paths.home.clone();
    let home_skills = app.paths.home.clone();
    let (pets_val, skills_list) = tokio::join!(
        tokio::task::spawn_blocking(move || crate::pets::list_json(&home_pets, false)),
        crate::skills::list(home_skills, None),
    );
    let pet_count = pets_val.ok().and_then(|v| v["items"].as_array().map(|a| a.len()));
    let skill_count = skills_list.iter().filter(|x| matches!(x.source, crate::skills::Source::User)).count();

    Json(json!({
        "accounts": { "claude": claude, "codex": codex, "agy": agy },
        "remote": {
            "feishu_bound": feishu_bound,
            "connected": notify_status.connected,
            "error": Value::Null,
            "hooks": hooks,
        },
        "tools": { "mcp_enabled": mcp_enabled },
        "skills": { "user_count": skill_count },
        "pet": { "enabled": pet_enabled, "count": pet_count },
    }))
}

async fn ai_network_check() -> Json<Value> {
    Json(serde_json::to_value(crate::ai_net_check::run().await).unwrap_or_default())
}

async fn agent_updates(State(app): State<App>) -> Json<Value> {
    Json(crate::agent_update::view(&app.store, &app.instances, &app.chat).await)
}

/// 立刻查一次新版本（同时清掉本机工具路径和版本缓存，拿到最新本机版本）
async fn agent_updates_check(State(app): State<App>) -> R<Json<Value>> {
    crate::tools::invalidate_detect_cache();
    crate::agent_update::invalidate_installed_cache();
    crate::agent_update::check(&app.store).await?;
    Ok(Json(crate::agent_update::view(&app.store, &app.instances, &app.chat).await))
}

#[derive(Deserialize)]
struct AgentAutoReq {
    auto: bool,
}

async fn agent_update_set(State(app): State<App>, Path(tool): Path<String>, Json(req): Json<AgentAutoReq>) -> R<Json<Value>> {
    crate::agent_update::set_auto(&app.store, &tool, req.auto)?;
    Ok(Json(json!({ "tool": tool, "auto": req.auto })))
}

#[derive(Deserialize)]
struct AgentSource {
    source: Option<String>,
}

/// 现在更新（进度看 `GET /tools/install/{tool}`）
async fn agent_update_start(State(app): State<App>, Path(tool): Path<String>, Query(q): Query<AgentSource>) -> R<impl IntoResponse> {
    let job = crate::agent_update::start(app.store.clone(), app.instances.clone(), app.chat.clone(), &tool, crate::agent_update::Update::Manual(q.source.as_deref())).await?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// 修复 / 重新安装（更新中途断网等导致损坏时恢复）
async fn agent_update_repair(State(app): State<App>, Path(tool): Path<String>, Query(q): Query<AgentSource>) -> R<impl IntoResponse> {
    let job = crate::agent_update::repair(app.store.clone(), app.instances.clone(), app.chat.clone(), &tool, q.source.as_deref()).await?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

// ---------------- 错误记录与问题报告 ----------------

async fn diag_list(State(app): State<App>) -> Json<Value> {
    Json(json!({ "errors": crate::diag::recent(), "can_report": app.account.session().is_some() }))
}

async fn diag_clear() -> Json<Value> {
    crate::diag::clear();
    Json(json!({ "errors": [] }))
}

#[derive(Deserialize)]
struct UiErrorReq {
    message: String,
    #[serde(default)]
    detail: String,
}

/// 管理台页面上的脚本错误，记进错误记录。
async fn diag_ui_error(Json(req): Json<UiErrorReq>) -> StatusCode {
    crate::diag::record_ui(&req.message, &req.detail);
    StatusCode::NO_CONTENT
}

async fn make_bundle(app: &App) -> crate::diag::Bundle {
    let instances = app.instances.list().await.unwrap_or_default();
    let meta = crate::diag::meta(app, &instances);
    let secrets = vec![app.access().code, super::mcp::McpConfig::load(&app.store).token];
    let logs = app.paths.home.join("logs");
    tokio::task::spawn_blocking(move || crate::diag::bundle(meta, &logs, &secrets)).await.unwrap_or_else(|_| crate::diag::Bundle { meta: json!({}), errors: String::new(), logs: String::new() })
}

/// 报告会附带的内容（发送前给用户预览）。
async fn diag_bundle(State(app): State<App>) -> Json<crate::diag::Bundle> {
    Json(make_bundle(&app).await)
}

/// 下载成文本文件（没登录或连不上服务器时，用户自己发给我们）。
async fn diag_bundle_text(State(app): State<App>) -> impl IntoResponse {
    let text = make_bundle(&app).await.text("");
    let name = format!("looklook-report-{}.txt", crate::util::now_rfc3339().replace([':', '.'], "-"));
    (
        [
            (axum::http::header::CONTENT_TYPE, "text/plain; charset=utf-8".to_string()),
            (axum::http::header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
        ],
        text,
    )
}

#[derive(Deserialize)]
struct ReportReq {
    description: String,
    #[serde(default)]
    contact: String,
    /// 附带运行信息、错误记录和日志
    #[serde(default)]
    include: bool,
}

async fn diag_report(State(app): State<App>, Json(req): Json<ReportReq>) -> R<Json<Value>> {
    let description = req.description.trim();
    if description.is_empty() {
        return Err(LocalError::invalid("description", "required"));
    }
    let b = if req.include { make_bundle(&app).await } else { crate::diag::Bundle { meta: json!({ "version": VERSION, "target": crate::paths::target() }), errors: String::new(), logs: String::new() } };
    let body = json!({
        "description": description,
        "contact": req.contact.trim(),
        "client_version": VERSION,
        "target": crate::paths::target(),
        "meta": b.meta,
        "errors": b.errors,
        "logs": b.logs,
    });
    Ok(Json(app.account.report(&body).await?))
}

// ---------------- 平台公共信息 ----------------

#[derive(Deserialize)]
struct LocaleQ {
    #[serde(default)]
    locale: Option<String>,
}

async fn promotions(State(app): State<App>, Query(q): Query<LocaleQ>) -> Json<Value> {
    let locale = q.locale.filter(|l| l == "en-US").unwrap_or_else(|| "zh-CN".into());
    let r: Result<Value, _> = app.account.platform().public(&format!("/promotions?slot=client_home&locale={locale}")).await;
    Json(r.unwrap_or_else(|_| json!({ "items": [] })))
}

// ---------------- 模型服务商（第三方中转站，见 model.rs） ----------------

/// 平台推荐的服务商（含推广）；连不上平台时为空列表并带上错误码，已保存的选择照常显示。
async fn platform_providers(app: &App, locale: &str) -> Result<Vec<Value>, LocalError> {
    let r: Value = app.account.platform().public(&format!("/model-providers?locale={locale}")).await?;
    Ok(r.get("items").and_then(Value::as_array).cloned().unwrap_or_default())
}

#[derive(Deserialize)]
struct ModelQ {
    #[serde(default)]
    locale: Option<String>,
}

/// 平台推荐的服务商（含推广）和免责声明是否同意过
async fn get_model_providers(State(app): State<App>, Query(q): Query<ModelQ>) -> Json<Value> {
    let locale = q.locale.filter(|l| l == "en-US").unwrap_or_else(|| "zh-CN".into());
    let (providers, error) = match platform_providers(&app, &locale).await {
        Ok(p) => (p, None),
        Err(e) => (vec![], Some(e.code)),
    };
    Json(json!({ "accepted_at": crate::model::disclaimer_accepted(&app.store), "providers": providers, "error": error }))
}

#[derive(Deserialize)]
struct PresetQ {
    agent: String,
    #[serde(default)]
    locale: Option<String>,
}

/// 常见服务商的快速配置（model_presets.rs），带 models.dev 上这家现在的模型和价格
async fn model_presets(Query(q): Query<PresetQ>) -> R<Json<Value>> {
    if !matches!(q.agent.as_str(), "claude" | "codex") {
        return Err(LocalError::invalid("agent", "enum"));
    }
    let cat = crate::pricing::catalog();
    Ok(Json(json!({
        "presets": crate::model_presets::list(&q.agent, q.locale.as_deref() == Some("en-US")),
        "pricing": cat.map(|c| json!({ "source": "models.dev", "fetched_at": c.fetched_at })),
    })))
}

/// 平台推荐的服务商给某个客户端的接口地址（以平台下发的为准，不信任请求里的）：返回 (名字, 地址)
async fn platform_endpoint(app: &App, id: &str, client: &str) -> R<(String, String)> {
    let list = platform_providers(app, "zh-CN").await?;
    let p = list.iter().find(|p| p["id"].as_str() == Some(id)).ok_or_else(|| LocalError::new("MODEL_PROVIDER_GONE"))?;
    let base_url = p["clients"]
        .as_array()
        .and_then(|cs| cs.iter().find(|c| c["client"].as_str() == Some(client)))
        .and_then(|c| c["base_url"].as_str())
        .ok_or_else(|| LocalError::new("MODEL_PROVIDER_GONE"))?;
    Ok((p["name"].as_str().unwrap_or_default().into(), base_url.into()))
}

/// 第三方接口的来源（Claude Code、Codex 共用）。先看免责声明；地址以平台下发的（推荐的服务商）
/// 或预设（常见服务商的快速配置）为准，不信任请求里的；没填名字时用服务商的名字。
struct ApiSource<'a> {
    agent: &'a str,
    accept: bool,
    /// 只是测试、列模型（不存）：不要求先同意免责声明、不算选用人数
    test: bool,
    provider_id: Option<String>,
    preset: Option<String>,
}

async fn api_source(app: &App, src: ApiSource<'_>, base_url: &mut Option<String>, name: &mut Option<String>) -> R<()> {
    if src.test {
    } else if src.accept {
        crate::model::accept_disclaimer(&app.store)?;
    } else if crate::model::disclaimer_accepted(&app.store).is_none() {
        return Err(LocalError::new("MODEL_DISCLAIMER_REQUIRED"));
    }
    let client = if src.agent == "codex" { "codex" } else { "claude_code" };
    let found = if let Some(id) = src.provider_id.filter(|s| !s.is_empty()) {
        let found = platform_endpoint(app, &id, client).await?;
        if src.test {
            *base_url = Some(found.1);
            return Ok(());
        }
        // 统计选用人数；失败不影响使用
        let account = app.account.clone();
        tokio::spawn(async move {
            if let Err(e) = account.select_model_provider(&id, client).await {
                tracing::debug!(error = %e, "模型服务商选用上报失败");
            }
        });
        Some(found)
    } else if let Some(p) = src.preset.as_deref().filter(|s| !s.is_empty()) {
        let p = crate::model_presets::get(p).ok_or_else(|| LocalError::invalid("preset", "not_found"))?;
        let url = if src.agent == "codex" { p.codex } else { p.claude };
        Some((p.name.to_string(), url.ok_or_else(|| LocalError::invalid("preset", "unsupported"))?.to_string()))
    } else {
        None
    };
    if let Some((n, url)) = found {
        *base_url = Some(url);
        if name.as_deref().is_none_or(|n| n.trim().is_empty()) {
            *name = Some(n);
        }
    }
    Ok(())
}

// ---------------- Claude Code 账号切换（见 claude_profiles.rs） ----------------

async fn set_team_profile(State(app): State<App>, caller: crate::actor::Actor, Path((engine,id)): Path<(String,String)>, Json(req): Json<AutoSwitchReq>) -> R<Json<Value>> {
    if !caller.is_owner() || !matches!(engine.as_str(),"claude"|"codex") { return Err(LocalError::not_found()); }
    crate::assistant::set_team(&app.store,&app.paths.home,&engine,&id,req.on)?;
    Ok(Json(if engine=="claude" {claude_profiles_view(&app)} else {codex_profiles_view(&app)}))
}

fn model_route_view(app: &App, engine: &str, id: &str, signature: &str, value: &mut Value) {
    let revision = crate::chat::next_profile::revision(signature);
    let check = app.store.get::<crate::model_proxy::Reachability>(&crate::model_proxy::probe_key(engine, id))
        .ok().flatten().filter(|check| check.revision == revision);
    value["route_revision"] = json!(revision);
    value["route_check"] = json!(check);
}

async fn probe_model_route(State(app): State<App>, actor: crate::actor::Actor, Path((engine, id)): Path<(String, String)>) -> R<Json<Value>> {
    use crate::{claude_profiles as cp, codex_profiles as xp, model_proxy};
    if !actor.is_owner() {
        return Err(LocalError::not_found());
    }
    let (base, proxy, signature) = match engine.as_str() {
        "claude" => {
            let p = cp::get(&app.store, &id).filter(|p| p.kind == cp::Kind::Api).ok_or_else(LocalError::not_found)?;
            let signature = cp::signature(&app.paths.home, &p);
            (p.base_url, p.proxy, signature)
        }
        "codex" => {
            let p = xp::get(&app.store, &id).filter(|p| p.is_api()).ok_or_else(LocalError::not_found)?;
            let signature = xp::signature(&app.paths.home, &p);
            (p.base_url, p.proxy, signature)
        }
        _ => return Err(LocalError::not_found()),
    };
    let base = base.ok_or_else(LocalError::not_found)?;
    let check = model_proxy::Reachability {
        revision: crate::chat::next_profile::revision(&signature),
        reached: model_proxy::probe(&proxy, &base).await?,
        at: app.account.clock.now_ms(),
    };
    app.store.set(&model_proxy::probe_key(&engine, &id), &check)?;
    Ok(Json(json!(check)))
}

fn claude_profiles_view(app: &App) -> Value {
    use crate::claude_profiles as cp;
    let profiles: Vec<Value> = cp::list(&app.store)
        .into_iter()
        .map(|p| {
            let mut v = json!(p);
            if p.id == cp::OFFICIAL {
                let state = cp::config_paths(&app.paths.home, &p).1;
                let account = std::fs::read(state).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
                v["email"] = json!(account.as_ref().and_then(|a| a["oauthAccount"]["emailAddress"].as_str()));
            }
            model_route_view(app, "claude", &p.id, &cp::signature(&app.paths.home, &p), &mut v);
            if p.kind == cp::Kind::Api {
                v["team_enabled"] = json!(crate::assistant::team_allowed(&app.store,&app.paths.home,"claude",&p.id));
                v["key_set"] = json!(cp::key_set(&app.paths.home, &p.id));
                v["quota"] = json!(p.base_url.as_deref().is_some_and(crate::provider_quota::supported));
            }
            v
        })
        .collect();
    json!({
        "model_proxy": true,
        "default": cp::default_id(&app.store),
        "profiles": profiles,
        "accepted_at": crate::model::disclaimer_accepted(&app.store),
    })
}

fn visible_profiles(mut data: Value, caller: &crate::actor::Actor) -> Value {
    if caller.is_owner() { return data; }
    let default = data["default"].clone();
    let profiles: Vec<_> = data["profiles"].as_array_mut().into_iter().flatten()
        .filter(|p| p["team_enabled"] == true)
        .map(|p| json!({"id":p["id"],"name":p["name"],"kind":"api","key_set":true,"team_enabled":true}))
        .collect();
    let selected = profiles.iter().any(|p|p["id"]==default).then_some(default);
    json!({"profiles":profiles,"default":selected,"auto_switch":false})
}

async fn get_claude_profiles(State(app): State<App>, caller: crate::actor::Actor) -> Json<Value> {
    Json(visible_profiles(claude_profiles_view(&app), &caller))
}

/// 登录状态（`claude auth status`，要一两秒）：界面每个账号单独问
async fn claude_profile_status(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let p = crate::claude_profiles::get(&app.store, &id).ok_or_else(LocalError::not_found)?;
    Ok(Json(crate::claude_profiles::status(app.instances.shell(), &app.paths.home, &p).await))
}

#[derive(serde::Deserialize)]
struct RefreshUsage { refresh: Option<u8> }

/// 查官方账号的订阅用量（`claude -p /usage`，要几秒）；顺便给出登录状态，登录失效时界面提示重新登录
async fn claude_profile_usage(State(app): State<App>, Path(id): Path<String>, axum::extract::Query(q): axum::extract::Query<RefreshUsage>) -> R<Json<Value>> {
    Ok(Json(app.chat.profile_usage("claude", id, q.refresh == Some(1)).await?))
}

// ---------------- Codex 配置（见 codex_profiles.rs） ----------------

fn codex_profiles_view(app: &App) -> Value {
    use crate::codex_profiles as xp;
    let profiles: Vec<Value> = xp::list(&app.store)
        .into_iter()
        .map(|p| {
            let mut v = json!(p);
            v["kind"] = json!(if p.is_api() { "api" } else { "official" });
            if p.id == xp::OFFICIAL {
                v["email"] = json!(xp::local_email(&app.paths.home, &p));
            } else {
                v["name"] = json!(xp::display_name(&app.paths.home, &p));
            }
            model_route_view(app, "codex", &p.id, &xp::signature(&app.paths.home, &p), &mut v);
            if p.is_api() {
                v["team_enabled"] = json!(crate::assistant::team_allowed(&app.store,&app.paths.home,"codex",&p.id));
                v["key_set"] = json!(xp::key_set(&app.paths.home, &p.id));
                v["quota"] = json!(p.base_url.as_deref().is_some_and(crate::provider_quota::supported));
            }
            v
        })
        .collect();
    json!({ "model_proxy": true, "default": xp::default_id(&app.store), "auto_switch": xp::auto_switch(&app.store), "profiles": profiles, "accepted_at": crate::model::disclaimer_accepted(&app.store) })
}

async fn set_codex_auto_switch(State(app): State<App>, Json(req): Json<AutoSwitchReq>) -> R<Json<Value>> {
    crate::codex_profiles::set_auto_switch(&app.store, req.on)?;
    Ok(Json(codex_profiles_view(&app)))
}

async fn get_codex_profiles(State(app): State<App>, caller: crate::actor::Actor) -> Json<Value> {
    Json(visible_profiles(codex_profiles_view(&app), &caller))
}

#[derive(Deserialize)]
struct CodexProfileReq {
    kind: Option<String>,
    #[serde(flatten)]
    input: crate::codex_profiles::Input,
    #[serde(default)]
    accept: bool,
}

async fn codex_api_input(app: &App, req: &mut CodexProfileReq) -> R<()> {
    let src = ApiSource { agent: "codex", accept: req.accept, test: false, provider_id: req.input.provider_id.clone(), preset: req.input.preset.clone() };
    api_source(app, src, &mut req.input.base_url, &mut req.input.name).await
}

async fn add_codex_profile(State(app): State<App>, Json(mut req): Json<CodexProfileReq>) -> R<Json<Value>> {
    let p = if req.kind.as_deref() == Some("official") {
        crate::codex_profiles::add_official(&app.store, &app.paths.home)?
    } else {
        codex_api_input(&app, &mut req).await?;
        crate::codex_profiles::add(&app.store, &app.paths.home, req.input)?
    };
    let mut v = codex_profiles_view(&app);
    v["added"] = json!(p.id);
    Ok(Json(v))
}

async fn update_codex_profile(State(app): State<App>, Path(id): Path<String>, Json(mut req): Json<CodexProfileReq>) -> R<Json<Value>> {
    let p = crate::codex_profiles::get(&app.store, &id).ok_or_else(LocalError::not_found)?;
    if p.is_api() && (req.input.base_url.is_some() || req.input.provider_id.is_some() || req.input.preset.is_some()) {
        codex_api_input(&app, &mut req).await?;
    }
    crate::codex_profiles::update(&app.store, &app.paths.home, &id, req.input)?;
    Ok(Json(codex_profiles_view(&app)))
}

async fn delete_codex_profile(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    crate::codex_profiles::remove(&app.store, &app.paths.home, &id)?;
    app.chat.codex_drop_account(&id).await;
    Ok(Json(codex_profiles_view(&app)))
}

async fn set_default_codex_profile(State(app): State<App>, Json(req): Json<DefaultReq>) -> R<Json<Value>> {
    use crate::codex_profiles as xp;
    if let Some(expected) = req.route_revision {
        let p = xp::get(&app.store, &req.id).ok_or_else(|| LocalError::new("MODEL_ROUTE_CHANGED"))?;
        if crate::chat::next_profile::revision(&xp::signature(&app.paths.home, &p)) != expected {
            return Err(LocalError::new("MODEL_ROUTE_CHANGED"));
        }
    }
    xp::set_default(&app.store, &req.id)?;
    Ok(Json(codex_profiles_view(&app)))
}

#[derive(Deserialize)]
struct CodexDraftReq {
    #[serde(default)]
    id: Option<String>,
    #[serde(flatten)]
    input: crate::codex_profiles::Input,
}

async fn codex_draft(app: &App, mut req: CodexDraftReq) -> R<(crate::codex_profiles::Profile, String, Option<crate::model_proxy::Endpoint>)> {
    let src = ApiSource { agent: "codex", accept: false, test: true, provider_id: req.input.provider_id.clone(), preset: req.input.preset.clone() };
    api_source(app, src, &mut req.input.base_url, &mut req.input.name).await?;
    let (mut p, mut key) = crate::codex_profiles::draft(&app.store, &app.paths.home, req.id.as_deref().filter(|s| !s.is_empty()), req.input)?;
    let route = p.proxy.enabled.then(|| p.proxy.listen(p.base_url.as_deref().unwrap_or_default(), &key, crate::model_proxy::Protocol::Codex)).transpose()?;
    if let Some(ref r) = route {
        p.base_url = Some(r.url.clone());
        key = r.token.clone();
    }
    Ok((p, key, route))
}

/// 测默认模型和每个对应过的模型（直接请求服务商的 Responses 接口，见 model_test.rs）
async fn test_codex_profile(State(app): State<App>, Json(req): Json<CodexDraftReq>) -> R<Json<Value>> {
    let (p, key, _route) = codex_draft(&app, req).await?;
    let mut list: Vec<(String, String)> = vec![];
    if let Some(m) = p.model.as_deref() {
        list.push(("main".into(), p.remote(m)));
    }
    // 默认模型就是对应过的那个时上面测过了
    for (native, remote) in p.models.iter().filter(|(n, _)| p.model.as_deref() != Some(n.as_str())) {
        list.push((native.clone(), remote.clone()));
    }
    if p.native_models {
        let catalog = app.chat.codex_models_catalog().await;
        let options = catalog.as_array().map(Vec::as_slice).unwrap_or_default();
        if let Some(m) = options.iter().find(|m| m["default"] == true).or_else(|| options.iter().find(|m| m["section"] == "main")) {
            if let Some(id) = m["value"].as_str() {
                list.push(("main".into(), id.to_owned()));
            }
        }
    }
    if list.is_empty() {
        return Err(LocalError::invalid("model", "required"));
    }
    Ok(Json(crate::model_test::codex(p.base_url.as_deref().unwrap_or_default(), &key, &list).await))
}

async fn codex_provider_models(State(app): State<App>, Json(req): Json<CodexDraftReq>) -> R<Json<Value>> {
    let (p, key, _route) = codex_draft(&app, req).await?;
    let base = p.base_url.unwrap_or_default();
    let list = crate::chat::models::fetch_models(&format!("{}/models", base.trim_end_matches('/')), &key).await;
    Ok(Json(json!({ "models": list, "error": list.is_none() })))
}

/// Codex 自己的模型目录（“模型对应”左边那一列）
async fn codex_catalog(State(app): State<App>) -> Json<Value> {
    Json(json!({ "models": app.chat.codex_models_catalog().await }))
}

/// 模型设置（上下文窗口、自动压缩等，见 model_tuning.rs）；本机默认也能设
async fn set_codex_tuning(State(app): State<App>, Path(id): Path<String>, Json(req): Json<crate::model_tuning::CodexTuning>) -> R<Json<Value>> {
    crate::codex_profiles::set_tuning(&app.store, &id, req)?;
    Ok(Json(codex_profiles_view(&app)))
}

/// 用户自己的 `config.toml` 里和上下文、压缩、强度有关的键（“模型设置”里不填时 Codex 照这些）
async fn codex_tuning_current(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let p = crate::codex_profiles::get(&app.store, &id).ok_or_else(LocalError::not_found)?;
    let path = p.home(&app.paths.home).join("config.toml");
    let doc = std::fs::read_to_string(&path).ok().and_then(|t| t.parse::<toml_edit::DocumentMut>().ok());
    let item = |k: &str| doc.as_ref().and_then(|d| d.get(k)).and_then(|i| i.as_value()).map(|v| match v {
        toml_edit::Value::Integer(n) => json!(*n.value()),
        toml_edit::Value::String(s) => json!(s.value()),
        other => json!(other.to_string().trim()),
    });
    let shown = dirs::home_dir().and_then(|h| path.strip_prefix(h).ok().map(|r| format!("~/{}", r.display()))).unwrap_or_else(|| path.display().to_string());
    Ok(Json(json!({
        "source": shown,
        "context_window": item("model_context_window"),
        "compact_limit": item("model_auto_compact_token_limit"),
        "effort": item("model_reasoning_effort"),
        "summary": item("model_reasoning_summary"),
        "verbosity": item("model_verbosity"),
        "model": item("model"),
    })))
}

/// 所选 Codex 账号的订阅额度；第三方配置仍从各供应商的额度接口读取。
async fn codex_profile_usage(State(app): State<App>, Path(id): Path<String>, axum::extract::Query(q): axum::extract::Query<RefreshUsage>) -> R<Json<Value>> {
    Ok(Json(app.chat.profile_usage("codex", id, q.refresh == Some(1)).await?))
}

async fn codex_profile_status(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let p = crate::codex_profiles::get(&app.store, &id).ok_or_else(LocalError::not_found)?;
    if p.is_api() {
        return Ok(Json(json!({ "key_set": crate::codex_profiles::key_set(&app.paths.home, &p.id) })));
    }
    Ok(Json(crate::codex_profiles::status(app.instances.shell(), &app.paths.home, &p).await))
}

#[derive(Deserialize, Default)]
struct CodexProfileLoginReq {
    #[serde(default)]
    how: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
}

#[derive(Deserialize)]
struct CodexProfileCallbackReq {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    code: Option<String>,
}

async fn login_codex_profile(State(app): State<App>, Path(id): Path<String>, req: Option<Json<CodexProfileLoginReq>>) -> R<Json<crate::chat::codex_chat::CodexLoginState>> {
    let p = crate::codex_profiles::get(&app.store, &id).ok_or_else(LocalError::not_found)?;
    if p.is_api() {
        return Err(LocalError::invalid("id", "not_official"));
    }
    let body = req.map(|Json(v)| v).unwrap_or_default();
    let how = body.how.as_deref().unwrap_or("browser");
    Ok(Json(app.chat.codex_login_start_core(app.chat.codex_hub(&p), how, body.api_key.as_deref()).await?))
}

async fn codex_login_state(State(app): State<App>, Path(id): Path<String>) -> R<Json<crate::chat::codex_chat::CodexLoginState>> {
    let p = crate::codex_profiles::get(&app.store, &id).ok_or_else(LocalError::not_found)?;
    if p.is_api() {
        return Err(LocalError::invalid("id", "not_official"));
    }
    app.chat.codex_login_poll(app.chat.codex_hub(&p)).await.map(Json).ok_or_else(LocalError::not_found)
}

async fn codex_login_callback(State(app): State<App>, Path(id): Path<String>, Json(req): Json<CodexProfileCallbackReq>) -> R<Json<crate::chat::codex_chat::CodexLoginState>> {
    let p = crate::codex_profiles::get(&app.store, &id).ok_or_else(LocalError::not_found)?;
    if p.is_api() {
        return Err(LocalError::invalid("id", "not_official"));
    }
    let raw = req.url.as_deref().or(req.code.as_deref()).unwrap_or("");
    Ok(Json(app.chat.codex_login_callback(app.chat.codex_hub(&p), raw).await?))
}

#[derive(Deserialize)]
struct CancelCodexLogin {
    login_id: Option<String>,
}

async fn cancel_codex_login(State(app): State<App>, Path(id): Path<String>, Query(q): Query<CancelCodexLogin>) -> R<StatusCode> {
    let p = crate::codex_profiles::get(&app.store, &id).ok_or_else(LocalError::not_found)?;
    if p.is_api() {
        return Err(LocalError::invalid("id", "not_official"));
    }
    let _ = app.chat.codex_login_cancel_any(app.chat.codex_hub(&p), q.login_id.as_deref()).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn logout_codex_profile(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let p = crate::codex_profiles::get(&app.store, &id).ok_or_else(LocalError::not_found)?;
    if p.is_api() {
        return Err(LocalError::invalid("id", "not_official"));
    }
    app.chat.codex_logout_server(app.chat.codex_hub(&p)).await;
    crate::codex_profiles::logout(app.instances.shell(), &app.paths.home, &p).await?;
    Ok(Json(codex_profiles_view(&app)))
}

// ---------------- 用量统计（见 usage_stats.rs） ----------------

#[derive(Deserialize)]
struct UsageQ {
    #[serde(default)]
    merge: bool,
    hour: Option<u8>,
    group: Option<u64>,
    zone: Option<String>,
    #[serde(default = "default_days")]
    days: u32,
    /// 界面所在时区比 UTC 早多少分钟
    #[serde(default)]
    tz: i32,
    /// 只看这一天（当地日期 YYYY-MM-DD，点了图上的一根柱子）：这一天按小时，明细也只算这一天
    #[serde(default)]
    date: Option<String>,
}

fn default_days() -> u32 {
    30
}

async fn usage_stats(State(app): State<App>, caller: crate::actor::Actor, Query(q): Query<UsageQ>) -> R<Json<Value>> {
    // 跨设备合并会附带本机所有计量事件的匿名标识，只允许设备主人访问。
    if q.merge && !caller.is_owner() {
        let mut e = LocalError::new("FORBIDDEN");
        e.status = StatusCode::FORBIDDEN;
        return Err(e);
    }
    blocking(move || Ok(Json(crate::usage_stats::drill_report(&app.store, q.days, q.tz, q.date.as_deref(), q.zone.as_deref(),
        &crate::usage_stats::Drill { hour: q.hour, group: q.group, merge: q.merge })))).await
}

/// 马上重新扫一遍
async fn usage_stats_scan(State(app): State<App>, Query(q): Query<UsageQ>) -> Json<Value> {
    crate::usage_stats::scan(app.paths.home.clone(), app.store.clone()).await;
    Json(crate::usage_stats::report(&app.store, q.days, q.tz, q.date.as_deref(), q.zone.as_deref()))
}

/// 马上更新价格（models.dev、本机 Claude Code 自带的价格表），再扫一遍
async fn usage_stats_pricing(State(app): State<App>, Query(q): Query<UsageQ>) -> Json<Value> {
    crate::pricing::refresh_now(&app.paths.home).await;
    crate::usage_stats::scan(app.paths.home.clone(), app.store.clone()).await;
    Json(crate::usage_stats::report(&app.store, q.days, q.tz, q.date.as_deref(), q.zone.as_deref()))
}

/// 本机有没有在运行 Ollama（添加第三方接口时一键填好，见 provider_quota.rs）
async fn ollama() -> Json<Value> {
    Json(json!({ "ollama": crate::provider_quota::ollama().await }))
}

#[derive(Deserialize)]
struct ClaudeProfileReq {
    #[serde(flatten)]
    input: crate::claude_profiles::Input,
    /// 同意免责声明（第一次添加第三方接口时必须）
    #[serde(default)]
    accept: bool,
}

/// 第三方接口：免责声明、地址来源（见 [`api_source`]）；快速配置没说 Key 怎么发时按预设的
async fn claude_api_input(app: &App, req: &mut ClaudeProfileReq) -> R<()> {
    let src = ApiSource { agent: "claude", accept: req.accept, test: false, provider_id: req.input.provider_id.clone(), preset: req.input.preset.clone() };
    api_source(app, src, &mut req.input.base_url, &mut req.input.name).await?;
    if req.input.auth.is_none() {
        req.input.auth = req.input.preset.as_deref().and_then(crate::model_presets::get).map(|p| p.auth);
    }
    Ok(())
}

async fn add_claude_profile(State(app): State<App>, Json(mut req): Json<ClaudeProfileReq>) -> R<Json<Value>> {
    if req.input.kind == Some(crate::claude_profiles::Kind::Api) {
        claude_api_input(&app, &mut req).await?;
    }
    let p = crate::claude_profiles::add(&app.store, &app.paths.home, req.input)?;
    let mut v = claude_profiles_view(&app);
    v["added"] = json!(p.id);
    Ok(Json(v))
}

async fn update_claude_profile(State(app): State<App>, Path(id): Path<String>, Json(mut req): Json<ClaudeProfileReq>) -> R<Json<Value>> {
    let p = crate::claude_profiles::get(&app.store, &id).ok_or_else(LocalError::not_found)?;
    if p.kind == crate::claude_profiles::Kind::Api && (req.input.base_url.is_some() || req.input.provider_id.is_some() || req.input.preset.is_some()) {
        claude_api_input(&app, &mut req).await?;
    }
    crate::claude_profiles::update(&app.store, &app.paths.home, &id, req.input)?;
    Ok(Json(claude_profiles_view(&app)))
}

/// 测试、列模型用的表单（还没保存的也行）：`id` 是在编辑的那个（Key 没填时用它保存的）
#[derive(Deserialize)]
struct ClaudeDraftReq {
    #[serde(default)]
    id: Option<String>,
    #[serde(flatten)]
    input: crate::claude_profiles::Input,
}

async fn claude_draft(app: &App, mut req: ClaudeDraftReq) -> R<(crate::claude_profiles::Profile, String, Option<crate::model_proxy::Endpoint>)> {
    let src = ApiSource { agent: "claude", accept: false, test: true, provider_id: req.input.provider_id.clone(), preset: req.input.preset.clone() };
    api_source(app, src, &mut req.input.base_url, &mut req.input.name).await?;
    if req.input.auth.is_none() {
        req.input.auth = req.input.preset.as_deref().and_then(crate::model_presets::get).map(|p| p.auth);
    }
    let (mut p, mut key) = crate::claude_profiles::draft(&app.store, &app.paths.home, req.id.as_deref().filter(|s| !s.is_empty()), req.input)?;
    let route = p.proxy.enabled.then(|| p.proxy.listen(p.base_url.as_deref().unwrap_or_default(), &key, p.protocol())).transpose()?;
    if let Some(ref r) = route {
        p.base_url = Some(r.url.clone());
        key = r.token.clone();
    }
    Ok((p, key, route))
}

/// 每个档位（默认和四个别名）真的跑一次 Claude Code，见 model_test.rs
async fn test_claude_profile(State(app): State<App>, Json(req): Json<ClaudeDraftReq>) -> R<Json<Value>> {
    let (p, key, _route) = claude_draft(&app, req).await?;
    let env = crate::claude_profiles::test_env(&p, &key).ok_or_else(|| LocalError::invalid("base_url", "invalid"))?;
    let slots = p.models.slots();
    Ok(Json(crate::model_test::claude(app.instances.shell(), &app.paths.home, &env, &slots).await))
}

/// 服务商自己列出的模型（表单里给每个档位选）
async fn claude_provider_models(State(app): State<App>, Json(req): Json<ClaudeDraftReq>) -> R<Json<Value>> {
    let (p, key, _route) = claude_draft(&app, req).await?;
    let base = p.base_url.unwrap_or_default();
    let list = crate::chat::models::fetch_models(&format!("{}/v1/models?limit=1000", base.trim_end_matches('/')), &key).await;
    Ok(Json(json!({ "models": list, "error": list.is_none() })))
}

/// 模型设置（上下文窗口、自动压缩等，见 model_tuning.rs）；本机默认账号也能设
async fn set_claude_tuning(State(app): State<App>, Path(id): Path<String>, Json(req): Json<crate::model_tuning::ClaudeTuning>) -> R<Json<Value>> {
    crate::claude_profiles::set_tuning(&app.store, &id, req)?;
    Ok(Json(claude_profiles_view(&app)))
}

/// 用户自己的 settings.json（这个账号的配置目录 + 用户家目录下不含项目的）里和上下文、压缩有关的设置
async fn claude_tuning_current(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let p = crate::claude_profiles::get(&app.store, &id).ok_or_else(LocalError::not_found)?;
    let (config_dir, state_file) = crate::claude_profiles::config_paths(&app.paths.home, &p);
    // 不在哪个项目里：工作目录给一个没有 .claude 的地方（家目录的 ~/.claude 会被当成项目设置再读一遍）
    let nowhere = app.paths.home.join("run").join("no-project");
    let mut ctx = crate::chat::models::Ctx { config_dir, state_file, workdir: &nowhere, env: Default::default() };
    crate::chat::models::merge_settings_env(&mut ctx);
    Ok(Json(tokio::task::block_in_place(|| crate::chat::models::user_tuning(&ctx))))
}

/// 删掉。另外登录的官方账号先让 Claude Code 自己退出登录（吊销令牌、删 macOS 钥匙串条目），失败也接着删目录。
async fn delete_claude_profile(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    use crate::claude_profiles as cp;
    let p = cp::get(&app.store, &id).ok_or_else(LocalError::not_found)?;
    // 本机默认账号只是从列表里去掉，不退出登录（~/.claude 是用户自己的，终端里直接用 claude 也靠它）
    if p.kind == cp::Kind::Official && p.id != cp::OFFICIAL {
        if let Some(cli) = crate::agents::claude_cli(app.instances.shell()).await {
            let dir = cp::account_dir(&app.paths.home, &id);
            let r = crate::agents::cli_output(app.instances.shell(), &cli, &["auth", "logout"], &[("CLAUDE_CONFIG_DIR", Some(dir.as_os_str()))], std::time::Duration::from_secs(30)).await;
            if let Err(e) = r {
                tracing::warn!(error = %e, profile = %id, "claude auth logout 失败");
            }
        }
    }
    cp::remove(&app.store, &app.paths.home, &id)?;
    Ok(Json(claude_profiles_view(&app)))
}

#[derive(Deserialize)]
struct DefaultReq {
    id: String,
    route_revision: Option<String>,
}

async fn set_default_claude_profile(State(app): State<App>, Json(req): Json<DefaultReq>) -> R<Json<Value>> {
    use crate::claude_profiles as cp;
    if let Some(expected) = req.route_revision {
        let p = cp::get(&app.store, &req.id).ok_or_else(|| LocalError::new("MODEL_ROUTE_CHANGED"))?;
        if crate::chat::next_profile::revision(&cp::signature(&app.paths.home, &p)) != expected {
            return Err(LocalError::new("MODEL_ROUTE_CHANGED"));
        }
    }
    cp::set_default(&app.store, &req.id)?;
    Ok(Json(claude_profiles_view(&app)))
}

/// Only the original CLI on the target machine handles the authorization code.
async fn login_claude_profile(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    use crate::claude_profiles as cp;
    let p = cp::get(&app.store, &id).filter(|p|p.kind == cp::Kind::Official).ok_or_else(LocalError::not_found)?;
    if id != cp::OFFICIAL { cp::prepare_dir(&app.paths.home,&id)?; }
    let dir = cp::config_paths(&app.paths.home,&p).0.display().to_string();
    let command = if cfg!(windows) {
        format!("$env:CLAUDE_CONFIG_DIR='{}'; claude auth login",dir.replace('\'', "''"))
    } else {
        format!("CLAUDE_CONFIG_DIR='{}' claude auth login",dir.replace('\'', "'\\''"))
    };
    Ok(Json(json!({"state":"local","command":command})))
}

#[derive(Deserialize)]
struct LoginCodeReq {
    code: String,
}

async fn logout_claude_profile(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let p = crate::claude_profiles::get(&app.store, &id).ok_or_else(LocalError::not_found)?;
    crate::claude_profiles::logout(app.instances.shell(), &app.paths.home, &p).await?;
    Ok(Json(claude_profiles_view(&app)))
}

// ---------------- Antigravity（agy）账号切换（见 agy_profiles.rs） ----------------

fn agy_profiles_view(app: &App) -> Value {
    use crate::agy_profiles as ap;
    let profiles: Vec<Value> = ap::list(&app.store)
        .into_iter()
        .map(|p| {
            let mut v = json!(p);
            v["kind"] = json!("official");
            if p.id == ap::OFFICIAL {
                v["email"] = json!(ap::local_email(&app.paths.home, &p.id).or(p.email));
            }
            v
        })
        .collect();
    json!({
        "default": ap::default_id(&app.store),
        "profiles": profiles,
        // 额度用完时自动换账号接着（多账号时）
        "auto_switch": ap::auto_switch(&app.store),
    })
}

async fn get_agy_profiles(State(app): State<App>, caller: crate::actor::Actor) -> Json<Value> {
    Json(visible_profiles(agy_profiles_view(&app), &caller))
}

#[derive(Deserialize)]
struct AutoSwitchReq {
    on: bool,
}

async fn set_agy_auto_switch(State(app): State<App>, Json(req): Json<AutoSwitchReq>) -> R<Json<Value>> {
    crate::agy_profiles::set_auto_switch(&app.store, req.on)?;
    Ok(Json(agy_profiles_view(&app)))
}

#[derive(Deserialize, Default)]
struct AgyProfileReq {
    #[serde(default)]
    name: Option<String>,
}

async fn add_agy_profile(State(app): State<App>, Json(req): Json<AgyProfileReq>) -> R<Json<Value>> {
    let p = crate::agy_profiles::add(&app.store, &app.paths.home, req.name.as_deref())?;
    let mut v = agy_profiles_view(&app);
    v["added"] = json!(p.id);
    Ok(Json(v))
}

async fn update_agy_profile(State(app): State<App>, Path(id): Path<String>, Json(req): Json<AgyProfileReq>) -> R<Json<Value>> {
    crate::agy_profiles::update(&app.store, &id, req.name.as_deref())?;
    Ok(Json(agy_profiles_view(&app)))
}

async fn delete_agy_profile(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    crate::agy_profiles::remove(&app.store, &app.paths.home, &id)?;
    app.chat.agy_drop_profile(&id).await;
    Ok(Json(agy_profiles_view(&app)))
}

async fn logout_agy_profile(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    crate::agy_profiles::logout(&app.store, &app.paths.home, &id)?;
    app.chat.agy_drop_profile(&id).await;
    Ok(Json(agy_profiles_view(&app)))
}

async fn set_default_agy_profile(State(app): State<App>, Json(req): Json<DefaultReq>) -> R<Json<Value>> {
    crate::agy_profiles::set_default(&app.store, &req.id)?;
    Ok(Json(agy_profiles_view(&app)))
}

async fn agy_profile_status(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    crate::agy_profiles::get(&app.store, &id).ok_or_else(LocalError::not_found)?;
    Ok(Json(crate::agy_profiles::status(&app.store, &app.paths.home, app.instances.shell(), &id).await))
}

async fn agy_profile_usage(State(app): State<App>, Path(id): Path<String>, axum::extract::Query(q): axum::extract::Query<RefreshUsage>) -> R<Json<Value>> {
    Ok(Json(app.chat.profile_usage("agy", id, q.refresh == Some(1)).await?))
}

/// 模型设置（自动压缩点，见 model_tuning.rs）；本机默认账号也能设。对话模式每轮结束时照它判断，终端里的 agy 新开时带上
async fn set_agy_tuning(State(app): State<App>, Path(id): Path<String>, Json(req): Json<crate::model_tuning::AgyTuning>) -> R<Json<Value>> {
    crate::agy_profiles::set_tuning(&app.store, &id, req)?;
    Ok(Json(agy_profiles_view(&app)))
}

/// 用户自己的启动环境里设了 `AGY_CLI_AUTO_COMPACT_OVERRIDE` 没有（“模型设置”里不填时 agy 照它）
async fn agy_tuning_current(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    crate::agy_profiles::get(&app.store, &id).ok_or_else(LocalError::not_found)?;
    let env = crate::chat::codex_app::user_env(app.instances.shell()).await.unwrap_or_default();
    let raw = env
        .into_iter()
        .rev()
        .find(|(k, _)| k == crate::model_tuning::AGY_AUTO_COMPACT_ENV)
        .map(|(_, v)| v);
    let t = raw
        .as_deref()
        .and_then(crate::model_tuning::parse_agy_compact)
        .and_then(|t| t.clean().ok())
        .unwrap_or_default();
    Ok(Json(json!({ "raw": raw, "compact_tokens": t.compact_tokens, "compact_pct": t.compact_pct })))
}

async fn login_agy_profile(State(app): State<App>, Path(id): Path<String>) -> R<Json<crate::agy_profiles::LoginView>> {
    Ok(Json(crate::agy_profiles::start_login(&app.paths.home, app.instances.shell(), app.store.clone(), &id).await?))
}

async fn agy_login_state(Path(id): Path<String>) -> R<Json<crate::agy_profiles::LoginView>> {
    crate::agy_profiles::login_state(&id).map(Json).ok_or_else(LocalError::not_found)
}

async fn agy_login_code(Path(id): Path<String>, Json(req): Json<LoginCodeReq>) -> R<Json<crate::agy_profiles::LoginView>> {
    Ok(Json(crate::agy_profiles::submit_login_code(&id, &req.code).await?))
}

async fn cancel_agy_login(Path(id): Path<String>) -> StatusCode {
    crate::agy_profiles::cancel_login(&id);
    StatusCode::NO_CONTENT
}

/// 系统监控时间范围：支持 Statbeam `span`（秒：900/3600/21600/86400/604800/2592000）及旧版 `range`。
#[derive(Deserialize)]
struct RangeQ {
    until: Option<i64>,
    #[serde(default)]
    range: String,
    #[serde(default)]
    span: Option<i64>,
}

/// 轻量健康检查：探测 SQLite 可用性与基础运行指标。
async fn health(State(app): State<App>) -> Json<Value> {
    let store = app.store.clone();
    let sqlite_ok = tokio::task::spawn_blocking(move || store.with(|c| c.query_row("SELECT 1", [], |r| r.get::<_, i64>(0))).is_ok())
        .await
        .unwrap_or(false);
    Json(json!({
        "ok": sqlite_ok,
        "sqlite_ok": sqlite_ok,
        "version": crate::account::VERSION,
        "chat_sse_lag_total": crate::diag::sse_lag_total(),
    }))
}

/// 系统页（Statbeam）：主机信息、最新采样、时间序列与时段峰值。
async fn metrics(State(app): State<App>, Query(q): Query<RangeQ>) -> Json<Value> {
    let span = crate::metrics::parse_span(q.span, &q.range);
    let m = app.metrics.clone();
    let view = tokio::task::spawn_blocking(move || match q.until {
        Some(end) => m.window(q.span.unwrap_or(span), Some(end)),
        None => m.view(span),
    }).await.unwrap_or_else(|_| json!({}));
    Json(view)
}

async fn metrics_egress(
    State(app): State<App>,
    Extension(access): Extension<Access>,
    caller: Option<Extension<crate::actor::Actor>>,
) -> Json<Value> {
    let admin = access.is_local() || caller.as_ref().is_some_and(|c| c.can(crate::actor::Perm::Manage));
    Json(app.metrics.egress.view_for(admin))
}

async fn metrics_egress_refresh(
    State(app): State<App>,
    Extension(access): Extension<Access>,
    caller: Option<Extension<crate::actor::Actor>>,
) -> Json<Value> {
    let admin = access.is_local() || caller.as_ref().is_some_and(|c| c.can(crate::actor::Perm::Manage));
    Json(app.metrics.egress.refresh(admin).await)
}

async fn update(State(app): State<App>, Query(q): Query<LocaleQ>) -> R<Json<Value>> {
    if let Some(l) = q.locale.as_deref() {
        app.updater.set_locale(l);
    }
    app.updater.check().await?;
    Ok(Json(app.updater.view()))
}

/// 下载并安装最新版本，完成后自动重启（进度见 `/api/status` 的 `update.job`）。
async fn update_install(State(app): State<App>) -> R<Json<Value>> {
    app.updater.start_install()?;
    Ok(Json(app.updater.view()))
}

/// 仅后台预下载并校验最新版本，不立即重启。
async fn update_download(State(app): State<App>) -> R<Json<Value>> {
    app.updater.start_download()?;
    Ok(Json(app.updater.view()))
}

/// 取消正在进行的更新下载（保留断点文件以便下次续传）。
async fn update_cancel(State(app): State<App>) -> R<Json<Value>> {
    let cancelled = app.updater.cancel();
    Ok(Json(json!({ "cancelled": cancelled, "update": app.updater.view() })))
}

#[derive(Deserialize, Default)]
struct RollbackReq {
    #[serde(default)]
    version: Option<String>,
}

/// 回退到上一个已验证的稳定版本并重启。
async fn update_rollback(State(app): State<App>, body: Option<Json<RollbackReq>>) -> R<Json<Value>> {
    let version = body.and_then(|Json(r)| r.version);
    let target = app.updater.start_rollback(version)?;
    Ok(Json(json!({ "target": target, "update": app.updater.view() })))
}

/// 立即下载并热切换小补丁（秒级生效，无需重启）。
async fn update_patch_apply(State(app): State<App>) -> R<Json<Value>> {
    app.updater.start_patch_install()?;
    Ok(Json(app.updater.view()))
}

#[derive(Deserialize)]
struct PatchAckReq {
    id: String,
}

/// 前端健康挂载后确认当前热补丁正常。
async fn update_patch_ack(State(app): State<App>, Json(req): Json<PatchAckReq>) -> R<Json<Value>> {
    let ok = app.updater.ack_patch(req.id.trim())?;
    Ok(Json(json!({ "ok": ok, "update": app.updater.view() })))
}

#[derive(Deserialize)]
struct PatchFailReq {
    id: String,
    #[serde(default)]
    reason: String,
}

/// 前端上报热补丁启动异常：立即自动热回退并拉黑坏补丁。
async fn update_patch_fail(State(app): State<App>, Json(req): Json<PatchFailReq>) -> R<Json<Value>> {
    let to = app.updater.fail_patch(req.id.trim(), req.reason.trim())?;
    Ok(Json(json!({ "rolled_back_to": to, "update": app.updater.view() })))
}

#[derive(Deserialize, Default)]
struct PatchRollbackReq {
    #[serde(default)]
    target: Option<String>,
}

/// 手动秒级热回退小补丁（可回退到上一补丁或 `"builtin"` 内置界面，无需重启）。
async fn update_patch_rollback(State(app): State<App>, body: Option<Json<PatchRollbackReq>>) -> R<Json<Value>> {
    let target = body.and_then(|Json(r)| r.target);
    let active = app.updater.rollback_patch(target)?;
    Ok(Json(json!({ "active": active, "update": app.updater.view() })))
}

#[derive(Deserialize)]
struct DismissReq {
    version: String,
}

/// 这个版本不再提醒（有更新的版本时再提醒）。
/// 看过“已更新到 x.y.z”的提示。
async fn update_seen(State(app): State<App>) -> R<Json<Value>> {
    app.updater.seen()?;
    Ok(Json(app.updater.view()))
}

/// 重启客户端（命令行 `looklook restart`）。
async fn restart(State(app): State<App>) -> R<Json<Value>> {
    app.updater.restart()?;
    Ok(Json(json!({ "pid": std::process::id() })))
}

async fn update_dismiss(State(app): State<App>, Json(req): Json<DismissReq>) -> R<Json<Value>> {
    app.updater.dismiss(req.version.trim())?;
    Ok(Json(app.updater.view()))
}

#[cfg(test)]
mod tests {

    #[tokio::test]
    async fn project_snapshot_preserves_other_windows_updates() {
        use super::*;
        use crate::gateway::termd_ws::tests::test_app;
        let home = tempfile::tempdir().unwrap();
        let app = test_app(home.path(), None);
        let save = |change| put_projects(State(app.clone()), Json(serde_json::from_value(change).unwrap()));
        let initial = save(json!({"items":[{"workdir":"a"}], "if_items":[]})).await.unwrap().0;
        let classic = save(json!({"items":[{"workdir":"b","pinned":true},{"workdir":"a"}]})).await.unwrap().0;
        let stale = save(json!({"items":[{"workdir":"c"}], "if_items":initial.items})).await.unwrap_err();
        assert_eq!(stale.code, "CONFLICT");
        let current = get_projects(State(app.clone())).await.unwrap().0;
        assert_eq!(current.items, classic.items);
        let saved = save(json!({"items":[{"workdir":"b","pinned":true}], "if_items":current.items})).await.unwrap().0;
        assert_eq!(saved.items.len(), 1);
        assert!(saved.items[0].pinned);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn history_index_imports_isolated_accounts_and_resumes_without_a_switch() {
        use super::*;
        use crate::history::{index, Query as HistoryQuery};
        let home = tempfile::tempdir().unwrap();
        use crate::gateway::termd_ws::tests::{locate_termd_bin, test_app};
        let app = test_app(home.path(), Some(locate_termd_bin()));
        let workdir = home.path().display().to_string();
        let a = crate::codex_profiles::add_official(&app.store, home.path()).unwrap();
        let b = crate::codex_profiles::add_official(&app.store, home.path()).unwrap();
        let make_log = |account: &crate::codex_profiles::Profile, id: &str, text: &str| {
            let dir = account.home(home.path()).join("sessions/2026/12/14");
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(format!("rollout-test-{id}.jsonl"));
            let meta = json!({"type":"session_meta","payload":{"id":id,"source":"cli","cwd":workdir,"model_provider":"openai"}});
            let msg = json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":text}]}});
            std::fs::write(&path, format!("{meta}\n{msg}\n")).unwrap();
            path
        };
        let path = make_log(&a, "first-thread", "first account transcript");
        make_log(&b, "second-thread", "second account transcript");
        make_log(&b, "first-thread", "partial copy");
        std::fs::write(a.home(home.path()).join("session_index.jsonl"), json!({"id":"first-thread","thread_name":"account A title"}).to_string()).unwrap();
        let query = || HistoryQuery { workdir: Some(workdir.clone()), ..Default::default() };
        let items = index::list(&app, query()).await.unwrap();
        assert_eq!(items.len(), 2);
        let first = items.iter().find(|c| c.id == "first-thread").unwrap();
        assert_eq!(first.title, "account A title");
        assert_eq!(first.source.profile_id.as_ref(), Some(&a.id));
        let public = serde_json::to_value(first).unwrap();
        assert!(!public.to_string().contains("codex-accounts"));
        assert!(public.get("profile_id").is_none() && public.get("provider").is_none());
        let deep = HistoryQuery { q: Some("first account transcript".into()), deep: Some(true), ..query() };
        assert!(index::list(&app, deep).await.unwrap()[0].snippet.is_some());
        let preview = history_preview(State(app.clone()), Path(("codex".into(), "first-thread".into())), Query(PreviewQuery { full: false })).await.unwrap();
        assert_eq!(preview.0["items"][0]["text"], "first account transcript");
        crate::codex_profiles::set_default(&app.store, &b.id).unwrap();
        let resume = || Input {
            workdir: Some(workdir.clone()), launch: Some("codex".into()), chat_ui: Some(true),
            resume: Some(crate::instances::Resume { id: "first-thread".into(), fork: false }), ..Default::default()
        };
        let view = create_session(&app, resume(), false).await.unwrap();
        assert_eq!(view.codex_profile.as_ref(), Some(&a.id));
        assert_eq!(crate::chat::binding(&app.store, &view.row.id).unwrap().transcript_path, path);
        app.instances.note_input(&view.row.id);
        let input_at = app.instances.input_at(&view.row.id).unwrap();
        app.instances.stop(&view.row.id).await.unwrap();
        let folders = history_folders(State(app.clone()), Query(FoldersQuery { scope: Some("projects".into()), per: Some(5) })).await.unwrap();
        let group = folders.0["items"].as_array().unwrap().iter().find(|f| f["workdir"] == workdir).unwrap();
        assert_eq!(group["total"], 2);
        let stopped = group["items"].as_array().unwrap().iter().find(|c| c["id"] == "first-thread").unwrap();
        assert_eq!(stopped["instance_id"], view.row.id);
        assert_eq!(stopped["running"], false);
        assert_eq!(stopped["instance_input_at"], crate::util::fmt_ms(input_at));
        let unbound = group["items"].as_array().unwrap().iter().find(|c| c["id"] == "second-thread").unwrap();
        assert!(unbound.get("instance_input_at").is_none());
        assert_eq!(create_session(&app, resume(), false).await.unwrap().row.id, view.row.id);
        assert_eq!(app.store.instances().unwrap().len(), 1);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(b.home(home.path()).join("sessions/2026/12/14/rollout-test-first-thread.jsonl")).unwrap();
        app.store.history.changed();
        index::current(&app).await.unwrap();
        assert!(index::lookup(&app.store, "codex", "first-thread").unwrap().is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn codex_switch_history_reopens_current_instance() {
        use super::*;
        let home = tempfile::tempdir().unwrap();
        let app = xfer::e2e::app(home.path(), "http://127.0.0.1:9", "deva", ed25519_dalek::SigningKey::from_bytes(&[7; 32]));
        let account = crate::codex_profiles::add_official(&app.store, home.path()).unwrap();
        let workdir = home.path().display().to_string();
        let id = app.instances.create(Input {
            name: Some("test".into()), launch: Some("codex".into()), workdir: Some(workdir.clone()),
            chat_ui: Some(true), codex_profile: Some(account.id.clone()), ..Default::default()
        }).await.unwrap().row.id;
        let dir = account.home(home.path()).join("sessions/2026/12/14");
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("rollout-test-aaaa.jsonl");
        let new = dir.join("rollout-test-bbbb.jsonl");
        let meta = |tid: &str| json!({"type":"session_meta","payload":{"id":tid,"source":"cli","cwd":workdir}});
        let msg = json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"switch test"}]}});
        let data = format!("{}\n{msg}\n", meta("aaaa"));
        std::fs::write(&old, &data).unwrap();
        let mut child = meta("bbbb");
        child["payload"]["history_base"] = json!({"thread_id":"aaaa","end_byte_offset":data.len()});
        std::fs::write(&new, child.to_string()).unwrap();
        app.store.set(&format!("chat.{id}"), &crate::chat::Binding { session_id: "bbbb".into(), transcript_path: new }).unwrap();
        app.store.set(&format!("codex.switches.{id}"), &["aaaa", "bbbb"]).unwrap();
        let q = crate::history::Query { workdir: Some(workdir), agent: Some("codex".into()), ..Default::default() };
        let items = crate::history::index::list(&app, q).await.unwrap();
        assert_eq!(items[0].source.logical_id, "aaaa");
        assert_eq!(items.len(), 1);
        assert_eq!((&*items[0].id, &*items[0].title), ("bbbb", "switch test"));
        let preview = history_preview(State(app.clone()), Path(("codex".into(), "bbbb".into())), Query(PreviewQuery { full: false })).await.unwrap();
        assert_eq!(preview.0["items"][0]["text"], "switch test");
        let resume = crate::instances::Resume { id: "aaaa".into(), fork: false };
        let view = create_session(&app, Input { resume: Some(resume), ..Default::default() }, false).await.unwrap();
        assert_eq!(view.row.id, id);
        assert_eq!(view.codex_profile, Some(account.id.clone()));
        assert_eq!(app.store.instances().unwrap().len(), 1);
        // 实例删掉后索引仍记得旧入口。删除账号后只读历史，不能静默交给默认账号。
        app.instances.delete(&id).await.unwrap();
        app.chat.forget(&id);
        crate::codex_profiles::remove(&app.store, home.path(), &account.id).unwrap();
        let q = crate::history::Query { workdir: Some(home.path().display().to_string()), ..Default::default() };
        let items = crate::history::index::list(&app, q).await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].source.logical_id, "aaaa");
        assert_eq!(items[0].instance_id, None);
        let preview = history_preview(State(app.clone()), Path(("codex".into(), "aaaa".into())), Query(PreviewQuery { full: false })).await.unwrap();
        assert_eq!(preview.0["items"][0]["text"], "switch test");
        let resume = crate::instances::Resume { id: "aaaa".into(), fork: false };
        let input = Input { launch: Some("codex".into()), resume: Some(resume), ..Default::default() };
        assert_eq!(create_session(&app, input, false).await.unwrap_err().code, "HISTORY_PROFILE_MISSING");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn codex_history_unifies_accounts_providers_and_keeps_stopped_sessions() {
        use super::*;
        let home = tempfile::tempdir().unwrap();
        let app = xfer::e2e::app(home.path(), "http://127.0.0.1:9", "deva", ed25519_dalek::SigningKey::from_bytes(&[9; 32]));
        let account = crate::codex_profiles::add_official(&app.store, home.path()).unwrap();
        let workdir = home.path().display().to_string();

        // 已停止的独立官方账号会话（未切换过账号）
        let stopped_id = app.instances.create(Input {
            name: Some("stopped-acc".into()),
            launch: Some("codex".into()),
            workdir: Some(workdir.clone()),
            chat_ui: Some(true),
            codex_profile: Some(account.id.clone()),
            ..Default::default()
        }).await.unwrap().row.id;

        let acc_dir = account.home(home.path()).join("sessions/2026/12/15");
        std::fs::create_dir_all(&acc_dir).unwrap();
        let write_conv = |dir: &std::path::Path, tid: &str, provider: &str, text: &str| {
            let p = dir.join(format!("rollout-2026-12-15T10-00-00-{tid}.jsonl"));
            let meta = json!({"type":"session_meta","payload":{"id":tid,"source":"cli","originator":"looklook","cwd":workdir,"model_provider":provider}});
            let msg = json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":text}]}});
            std::fs::write(&p, format!("{meta}\n{msg}\n")).unwrap();
            p
        };
        let stopped_rollout = write_conv(&acc_dir, "tid-stopped-acc", "openai", "已停止的独立账号会话");
        let _unbound_rollout = write_conv(&acc_dir, "tid-unbound-acc", "openai", "未打开的独立账号历史");
        app.store.set(
            &crate::chat::binding_key(&stopped_id),
            &crate::chat::Binding { session_id: "tid-stopped-acc".into(), transcript_path: stopped_rollout },
        ).unwrap();

        // list_history 无需切换记录也能统一列出独立账号的全部会话，并把已停止会话标上 instance_id
        let resp = list_history(
            State(app.clone()),
            Query(crate::history::Query { workdir: Some(workdir.clone()), agent: Some("codex".into()), ..Default::default() }),
        ).await.unwrap();
        let items = resp.0["items"].as_array().unwrap();
        let stopped_item = items.iter().find(|c| c["id"] == "tid-stopped-acc").expect("stopped isolated session visible");
        assert_eq!(stopped_item["instance_id"], stopped_id);
        let unbound_item = items.iter().find(|c| c["id"] == "tid-unbound-acc").expect("unbound isolated session visible");
        assert!(unbound_item["instance_id"].is_null());

        // 未绑定的独立账号历史可以直接预览
        let prev = history_preview(State(app.clone()), Path(("codex".into(), "tid-unbound-acc".into())), Query(PreviewQuery { full: false })).await.unwrap();
        assert_eq!(prev.0["items"][0]["text"], "未打开的独立账号历史");

        // 继续已停止会话：复用原实例并保留账号绑定
        let reused = create_session(
            &app,
            Input { launch: Some("codex".into()), workdir: Some(workdir.clone()), resume: Some(crate::instances::Resume { id: "tid-stopped-acc".into(), fork: false }), ..Default::default() },
            false,
        ).await.unwrap();
        assert_eq!(reused.row.id, stopped_id);
        assert_eq!(reused.codex_profile.as_deref(), Some(account.id.as_str()));

        let at = app.instances.archive(&stopped_id, false).await.unwrap();
        let req = Input { launch: Some("codex".into()), workdir: Some(workdir.clone()), prompt: Some("continue".into()),
            resume: Some(crate::instances::Resume { id: "tid-stopped-acc".into(), fork: false }), ..Default::default() };
        assert_eq!(create_session(&app, req, false).await.unwrap_err().code, "INSTANCE_ARCHIVED");
        let history = list_history(State(app.clone()), Query(crate::history::Query { workdir: Some(workdir.clone()), ..Default::default() })).await.unwrap();
        assert!(history.0["items"].as_array().unwrap().iter().any(|c| c["id"] == "tid-stopped-acc" && c["archived_at"] == at));
        app.instances.restore(&stopped_id, Some(at)).await.unwrap();

        // 继续未绑定的独立账号历史时，自动推断并沿用该独立账号
        assert_eq!(infer_codex_profile(&app, "tid-unbound-acc").as_deref(), Some(account.id.as_str()));
    }

    #[test]
    fn ssh_launch_line_quotes_paths_for_each_shell() {
        use crate::shells::Family;
        assert_eq!(super::ssh_launch_line("/usr/local/bin/looklook", "ab12", Family::Posix), "/usr/local/bin/looklook ssh ab12");
        assert_eq!(super::ssh_launch_line("/Users/o/My Apps/looklook", "ab12", Family::Posix), "'/Users/o/My Apps/looklook' ssh ab12");
        assert_eq!(super::ssh_launch_line("C:\\Program Files\\Looklook\\looklook.exe", "ab12", Family::Pwsh), "& 'C:\\Program Files\\Looklook\\looklook.exe' ssh ab12");
        assert_eq!(super::ssh_launch_line("C:\\Program Files\\Looklook\\looklook.exe", "ab12", Family::Cmd), "\"C:\\Program Files\\Looklook\\looklook.exe\" ssh ab12");
        for fam in [Family::Posix, Family::Pwsh, Family::Cmd] {
            assert_eq!(super::ssh_host_of("custom", &super::ssh_launch_line("C:\\Program Files\\Looklook\\looklook.exe", "ab12", fam)).as_deref(), Some("ab12"));
        }
        assert_eq!(super::ssh_host_of("shell", "/usr/bin/looklook ssh ab12"), None);
        assert_eq!(super::ssh_host_of("custom", "npm run dev"), None);
    }

    use super::*;
    use axum::http::Uri;

    fn hidden(qs: &str) -> Option<bool> {
        let uri: Uri = format!("/api/fs/list?{qs}").parse().unwrap();
        Query::<FsQ>::try_from_uri(&uri).ok().map(|q| q.0.hidden)
    }

    /// 远程打开：MCP 和 SSH 工具的开关能看能改，令牌不给，换令牌、装进 AI 助手被拒。
    #[tokio::test(flavor = "multi_thread")]
    async fn mcp_works_remotely() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;
        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let a = crate::ssh_transfer::e2e::app(home.path(), "http://127.0.0.1:9", "deva", key);
        let call = |access: Access, method: &str, path: &str, body: Value| {
            let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json").header(super::super::CLIENT_HEADER, "1").body(Body::from(body.to_string())).unwrap();
            req.extensions_mut().insert(access);
            let r = super::super::router(a.clone());
            async move {
                let r = r.oneshot(req).await.unwrap();
                let status = r.status();
                (status, serde_json::from_slice::<Value>(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap_or_default())
            }
        };
        let remote = || Access::Remote { host: "alice.looklook.test".into(), proto: "https".into(), org_ctx: None };

        let (st, v) = call(remote(), "PUT", "/api/mcp", json!({ "enabled": true, "ssh": false })).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let token = super::super::mcp::McpConfig::load(&a.store).token;
        assert!(!token.is_empty(), "远程打开时也要生成令牌");
        assert_eq!((v["enabled"].as_bool(), v["ssh"].as_bool(), v["token"].as_str()), (Some(true), Some(false), Some(token.as_str())));

        // 远程也能看令牌、换令牌（有两步验证兜着，和本机一样）
        let (_, v) = call(remote(), "GET", "/api/mcp", json!({})).await;
        assert_eq!(v["token"].as_str(), Some(token.as_str()));
        let (st, v) = call(remote(), "PUT", "/api/mcp", json!({ "rotate": true })).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let rotated = super::super::mcp::McpConfig::load(&a.store).token;
        assert!(rotated != token && v["token"].as_str() == Some(rotated.as_str()));
        // 装、卸不再拦远程（测试里 agents::install/uninstall 不碰真实配置，结果怎样都不能是 REMOTE_FORBIDDEN）
        for path in ["/api/mcp/install", "/api/mcp/uninstall"] {
            let (_, v) = call(remote(), "POST", path, json!({ "agent": "claude" })).await;
            assert_ne!(v["error"]["code"].as_str(), Some("REMOTE_FORBIDDEN"), "{path}");
        }

        let (_, v) = call(remote(), "PUT", "/api/mcp", json!({ "enabled": false })).await;
        assert_eq!(v["enabled"].as_bool(), Some(false));
    }

    /// 远程打开也能查看和修改访问控制与公网 HTTPS 直连（无头 Linux 场景）。
    #[tokio::test(flavor = "multi_thread")]
    async fn access_and_public_https_work_remotely() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;
        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[8u8; 32]);
        let a = crate::ssh_transfer::e2e::app(home.path(), "http://127.0.0.1:9", "devb", key);
        let call = |access: Access, method: &str, path: &str, body: Value| {
            let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json").header(super::super::CLIENT_HEADER, "1").body(Body::from(body.to_string())).unwrap();
            req.extensions_mut().insert(access);
            let r = super::super::router(a.clone());
            async move {
                let r = r.oneshot(req).await.unwrap();
                let status = r.status();
                (status, serde_json::from_slice::<Value>(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap_or_default())
            }
        };
        let remote = || Access::Remote { host: "alice.looklook.test".into(), proto: "https".into(), org_ctx: None };
        let rtc = || Access::Rtc { origin: "https://alice.looklook.test".into(), org_ctx: None };

        for make in [remote as fn() -> Access, rtc as fn() -> Access] {
            let (st, v) = call(make(), "GET", "/api/access", json!({})).await;
            assert_eq!(st, StatusCode::OK, "{v}");
            assert!(v.get("allow_lan").is_some());

            let (st, v) = call(make(), "PUT", "/api/access", json!({ "allow_lan": true, "code_enabled": true })).await;
            assert_eq!(st, StatusCode::OK, "{v}");
            assert_eq!((v["allow_lan"].as_bool(), v["code_enabled"].as_bool()), (Some(true), Some(true)));

            let (st, v) = call(make(), "GET", "/api/public-https", json!({})).await;
            assert_eq!(st, StatusCode::OK, "{v}");
            assert!(v.get("enabled").is_some());

            let (st, v) = call(make(), "PUT", "/api/public-https", json!({ "enabled": true })).await;
            assert_eq!(st, StatusCode::OK, "{v}");
            assert_eq!(v["enabled"].as_bool(), Some(true));

            // 未登录平台，若仍调用线路列表/测速，这里会报错。
            let (st, v) = call(make(), "GET", "/api/relays", json!({})).await;
            assert_eq!(st, StatusCode::OK, "{v}");
            assert_eq!(v["items"], json!([]));
            assert_eq!(v["public_direct"], true);

            let (st, v) = call(make(), "PUT", "/api/public-https", json!({ "enabled": false })).await;
            assert_eq!(st, StatusCode::OK, "{v}");
            assert_eq!(v["enabled"].as_bool(), Some(false));
            assert!(!*a.direct.public_direct().borrow());
        }

        for (urls, paused) in [
            (json!(["192.168.1.10:8443"]), false),
            (json!(["192.168.1.10:8443", "8.8.8.8:8443"]), true),
            (json!(["home.example.com:8443"]), true),
            (json!([]), false),
        ] {
            let (st, v) = call(remote(), "PUT", "/api/connection", json!({ "custom_urls": urls })).await;
            assert_eq!(st, StatusCode::OK, "{v}");
            let (st, v) = call(remote(), "GET", "/api/status", json!({})).await;
            assert_eq!(st, StatusCode::OK, "{v}");
            assert_eq!(v["public_direct"], paused);
            if paused {
                assert!(v["relay_check"].is_null());
            }
        }
    }

    #[test]
    fn fs_hidden_flag_accepts_numeric_and_words() {
        assert_eq!(hidden("path=C%3A%5CUsers%5Cimyth&hidden=0"), Some(false));
        assert_eq!(hidden("hidden=1"), Some(true));
        assert_eq!(hidden("hidden=true"), Some(true));
        assert_eq!(hidden("hidden=false"), Some(false));
        assert_eq!(hidden("path=x"), Some(false));
        assert_eq!(hidden("hidden=maybe"), None);
    }

    fn q(path: &std::path::Path, hidden: bool) -> FsQ {
        FsQ { path: path.display().to_string(), hidden, files: false, offset: 0, limit: None }
    }

    #[test]
    fn fs_list_with_files_puts_folders_first() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("zdir")).unwrap();
        std::fs::write(tmp.path().join("a.txt"), b"hello").unwrap();
        std::fs::write(tmp.path().join(".hidden"), b"x").unwrap();
        let r = list_dirs(&FsQ { files: true, ..q(tmp.path(), false) }).ok().unwrap();
        let names: Vec<_> = r.entries.iter().map(|e| (e.name.as_str(), e.is_dir, e.size)).collect();
        assert_eq!(names, [("zdir", true, None), ("a.txt", false, Some(5))]);
        assert!(r.entries.iter().all(|e| e.mtime_ms.is_some()));
        // 不带 files 时只列文件夹，也不带大小和时间
        let r = list_dirs(&q(tmp.path(), false)).ok().unwrap();
        assert_eq!(r.entries.len(), 1);
        assert!(r.entries[0].mtime_ms.is_none());
    }

    #[test]
    fn drive_roots_from_bitmask() {
        assert_eq!(drive_roots(0b1100), ["C:\\", "D:\\"]);
        assert_eq!(drive_roots(1 | 1 << 25), ["A:\\", "Z:\\"]);
        assert!(drive_roots(0).is_empty());
    }

    #[test]
    fn fs_list_missing_path_falls_back_to_parent() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("a")).unwrap();
        std::fs::create_dir(tmp.path().join(".h")).unwrap();
        let r = list_dirs(&q(&tmp.path().join("new/deeper"), false)).ok().unwrap();
        assert_eq!(r.path, tmp.path().display().to_string());
        assert!(!r.exists && !r.denied);
        assert_eq!(r.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["a"]);
        let r = list_dirs(&q(tmp.path(), true)).ok().unwrap();
        assert_eq!(r.entries.len(), 2);
    }

    /// 没有读权限时返回 `denied` 而不是报错；root 不受文件权限限制，跳过。
    #[cfg(unix)]
    #[test]
    fn fs_list_reports_permission_denied() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let locked = tmp.path().join("locked");
        std::fs::create_dir_all(locked.join("inner")).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let r = list_dirs(&q(&locked, false)).ok();
        let r2 = list_dirs(&q(&locked.join("inner"), false)).ok();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        let r = r.unwrap();
        assert!(r.denied && r.exists && r.entries.is_empty());
        assert_eq!(r.parent, Some(tmp.path().display().to_string()));
        // 上级不让进入：退到上级并标记 denied，而不是“不存在、将创建”
        let r2 = r2.unwrap();
        assert!(r2.denied);
        assert_eq!(r2.path, locked.display().to_string());
    }

    #[test]
    fn project_full_access_is_optional() {
        // 以前存下的（false 也是写明的）照旧；新建时没选过的不写，读出来是 None
        let old: Project = serde_json::from_value(serde_json::json!({ "workdir": "/a", "full_access": false })).unwrap();
        assert_eq!(old.full_access, Some(false));
        let quick: Project = serde_json::from_value(serde_json::json!({ "workdir": "/a", "launch": "claude" })).unwrap();
        assert_eq!(quick.full_access, None);
        assert!(serde_json::to_value(&quick).unwrap().get("full_access").is_none());
    }
}

// ---------------- 对话宠物（docs/PET_PACK.md） ----------------

#[derive(Deserialize)]
struct FreshQ {
    /// 前端发 `?fresh=1`：普通 bool 只认 true/false，`1` 会 400
    #[serde(default, deserialize_with = "de_flag")]
    fresh: bool,
}

async fn pets_list(State(app): State<App>, Query(q): Query<FreshQ>) -> Json<Value> {
    let home = app.paths.home.clone();
    Json(tokio::task::spawn_blocking(move || crate::pets::list_json(&home, q.fresh)).await.unwrap_or_default())
}

async fn pets_settings(State(app): State<App>) -> Json<crate::pets::PetSettings> {
    Json(crate::pets::PetSettings::load(&app.store).masked())
}

async fn put_pets_settings(State(app): State<App>, Json(s): Json<crate::pets::PetSettings>) -> R<Json<crate::pets::PetSettings>> {
    Ok(Json(s.save(&app.store)?))
}

async fn pets_manifest(State(app): State<App>, Path((source, id)): Path<(String, String)>) -> R<Json<Value>> {
    let home = app.paths.home.clone();
    let p = tokio::task::spawn_blocking(move || crate::pets::find(&home, &source, &id)).await.ok().flatten().ok_or_else(LocalError::not_found)?;
    Ok(Json(json!({ "key": p.key(), "source": p.source, "id": p.id, "manifest": p.manifest_out() })))
}

async fn pets_file(State(app): State<App>, Path((source, id, name)): Path<(String, String, String)>) -> R<Response> {
    crate::pets::serve(app.paths.home.clone(), source, id, name).await
}

/// 请求体是 zip（`.llpet`）：先存成临时文件再解压
async fn pets_import(State(app): State<App>, body: axum::body::Body) -> R<Json<Value>> {
    use futures_util::StreamExt;
    let base = crate::pets::local_dir(&app.paths.home);
    tokio::fs::create_dir_all(&base).await?;
    let tmp = tempfile::Builder::new().prefix(".upload-").suffix(".zip").tempfile_in(&base).map_err(anyhow::Error::from)?;
    let (file, path) = tmp.into_parts();
    let mut f = tokio::fs::File::from_std(file);
    let mut stream = body.into_data_stream();
    let mut size = 0u64;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| LocalError::new("UPLOAD_FAILED").with("message", e.to_string()))?;
        size += chunk.len() as u64;
        if size > crate::pets::MAX_PACK {
            return Err(crate::pets::pack_error(crate::pets::PackError { code: "too_big", detail: String::new() }));
        }
        tokio::io::AsyncWriteExt::write_all(&mut f, &chunk).await?;
    }
    drop(f);
    let home = app.paths.home.clone();
    let pack = tokio::task::spawn_blocking(move || {
        let r = crate::pets::import(&home, &path);
        drop(path);
        r
    })
    .await
    .map_err(anyhow::Error::from)?
    .map_err(crate::pets::pack_error)?;
    Ok(Json(pack.summary()))
}

#[derive(Deserialize)]
struct ImportPathQ {
    path: String,
}

/// 从这台电脑上选的文件 / 文件夹装（设置页“从电脑里选”）：不用经浏览器上传，远程打开时也能装电脑上的包
async fn pets_import_path(State(app): State<App>, Json(q): Json<ImportPathQ>) -> R<Json<Value>> {
    let home = app.paths.home.clone();
    // 文件选择弹窗把主目录下的路径写成 ~/…（Windows 是 ~\…），这里展开回完整路径
    let raw = q.path.trim();
    let path = match raw.strip_prefix('~').filter(|r| r.is_empty() || r.starts_with(['/', '\\'])) {
        Some(rest) => match dirs::home_dir() {
            Some(h) => h.join(rest.trim_start_matches(['/', '\\'])),
            None => std::path::PathBuf::from(raw),
        },
        None => std::path::PathBuf::from(raw),
    };
    if !path.is_absolute() {
        return Err(LocalError::invalid("path", "absolute"));
    }
    let pack = tokio::task::spawn_blocking(move || crate::pets::import_path(&home, &path))
        .await
        .map_err(anyhow::Error::from)?
        .map_err(crate::pets::pack_error)?;
    Ok(Json(pack.summary()))
}

#[derive(Deserialize)]
struct GithubScanQ {
    url: String,
}

/// 下载仓库、找出里面的宠物、校验，先不装：返回 `{token, repo, items}` 给用户挑
async fn pets_github_scan(State(app): State<App>, Json(q): Json<GithubScanQ>) -> R<Json<Value>> {
    let repo = crate::pet_github::parse(&q.url).ok_or_else(|| crate::pets::pack_error(crate::pets::perr("bad_repo", q.url.trim())))?;
    Ok(Json(crate::pet_github::scan(&app.paths.home, &repo).await.map_err(crate::pets::pack_error)?))
}

#[derive(Deserialize)]
struct GithubInstallQ {
    token: String,
    indexes: Vec<usize>,
}

async fn pets_github_install(State(app): State<App>, Json(q): Json<GithubInstallQ>) -> R<Json<Value>> {
    let home = app.paths.home.clone();
    let packs = tokio::task::spawn_blocking(move || crate::pet_github::install_staged(&home, &q.token, &q.indexes))
        .await
        .map_err(anyhow::Error::from)?
        .map_err(crate::pets::pack_error)?;
    Ok(Json(json!({ "items": packs.iter().map(crate::pets::Pack::summary).collect::<Vec<_>>() })))
}

async fn pets_github_preview(State(app): State<App>, Path((token, index)): Path<(String, usize)>) -> R<Response> {
    let home = app.paths.home.clone();
    let p = tokio::task::spawn_blocking(move || crate::pet_github::staged_preview(&home, &token, index)).await.ok().flatten().ok_or_else(LocalError::not_found)?;
    let ct = match p.extension().and_then(|e| e.to_str()) {
        Some("png") => "image/png",
        _ => "image/webp",
    };
    let bytes = tokio::fs::read(&p).await?;
    Ok(([(axum::http::header::CONTENT_TYPE, ct), (axum::http::header::CACHE_CONTROL, "no-store")], bytes).into_response())
}

#[derive(Deserialize)]
struct DeviceImportQ {
    device: String,
    id: String,
}

/// 从同一账户的另一台电脑导入它的宠物：后台下载、装好（见 pet_transfer.rs），马上返回这次的进度
async fn pets_device_import(State(app): State<App>, Json(q): Json<DeviceImportQ>) -> R<Json<crate::pet_transfer::Job>> {
    Ok(Json(crate::pet_transfer::start(&app, &q.device, &q.id)?))
}

async fn pets_device_jobs() -> Json<Value> {
    Json(crate::pet_transfer::list())
}

/// 另一台电脑来取包（只给自己导入的 `local` 宠物）
async fn pets_export(State(app): State<App>, Path((source, id)): Path<(String, String)>) -> R<Response> {
    if source != "local" {
        return Err(LocalError::not_found());
    }
    crate::pet_transfer::export_response(app.paths.home.clone(), id).await
}

async fn pets_delete(State(app): State<App>, Path((source, id)): Path<(String, String)>) -> R<StatusCode> {
    if source != "local" {
        return Err(LocalError::new("FORBIDDEN"));
    }
    crate::pets::remove(&app.paths.home, &id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// 对话页：按这个终端的启动类型（claude / codex）选宠物
#[derive(Deserialize)]
struct BondQ {
    #[serde(default)]
    add: std::collections::BTreeMap<String, u64>,
    day: Option<String>,
}

/// 好感度：加一些计数，返回累计的
async fn pets_bond(State(app): State<App>, Path((source, id)): Path<(String, String)>, Json(q): Json<BondQ>) -> R<Json<Value>> {
    if !crate::pets::valid_id(&id) || source.len() > 20 {
        return Err(LocalError::not_found());
    }
    let store = app.store.clone();
    let key = format!("{source}:{id}");
    tokio::task::spawn_blocking(move || crate::pets::bond_add(&store, &key, &q.add, q.day.as_deref())).await.map_err(|_| LocalError::new("INTERNAL"))?.map(Json)
}

async fn pet_pack(app: &App, source: &str, id: &str) -> R<crate::pets::Pack> {
    let home = app.paths.home.clone();
    let (s, i) = (source.to_string(), id.to_string());
    tokio::task::spawn_blocking(move || crate::pets::find(&home, &s, &i)).await.ok().flatten().ok_or_else(LocalError::not_found)
}

/// 台词：全部几套（包里带的只读 + 自己生成 / 导入的）、现在用哪套、生成进度（`pet_linesets.rs`）
async fn pets_lines(State(app): State<App>, Path((source, id)): Path<(String, String)>) -> R<Json<Value>> {
    let pack = pet_pack(&app, &source, &id).await?;
    let mut v = crate::pet_linesets::view(&app.store, &pack);
    v["job"] = json!(crate::pet_lines::job(&pack.key()));
    Ok(Json(v))
}

#[derive(Deserialize)]
struct GenQ {
    #[serde(default)]
    via: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    style: Option<String>,
    /// Claude Code 账号 / Codex 配置（空 = 看看里设的默认）
    #[serde(default)]
    profile: Option<String>,
    /// 这套台词叫什么（空 = 界面按风格、时间显示）
    #[serde(default)]
    name: Option<String>,
}

/// 按人设生成一套碎碎念文案（中英两套，花一次 token）：在后台跑，马上返回进度；做完新加一套、用上它、通知页面。
/// 包里带的、以前生成的都不动。这次的选择（用哪个、账号、模型、思考等级、风格）记进设置，下次打开还是它。
async fn pets_lines_generate(State(app): State<App>, Path((source, id)): Path<(String, String)>, Json(q): Json<GenQ>) -> R<Json<crate::pet_lines::Job>> {
    let pack = pet_pack(&app, &source, &id).await?;
    let mut settings = crate::pets::PetSettings::load(&app.store);
    let g = &mut settings.gen;
    if let Some(v) = q.via {
        g.via = v;
    }
    if let Some(v) = q.model {
        g.model = v.trim().to_string();
    }
    if let Some(v) = q.effort {
        g.effort = v.trim().to_string();
    }
    if let Some(v) = q.style {
        g.style = v.trim().to_string();
    }
    if let Some(v) = q.profile {
        g.profile = v.trim().to_string();
    }
    if !matches!(g.via.as_str(), "" | "auto" | "api" | "claude" | "codex") {
        return Err(LocalError::invalid("via", "one_of"));
    }
    let cfg = g.clone();
    let api = settings.api.clone();
    settings.save(&app.store)?;
    let name = q.name.unwrap_or_default();
    Ok(Json(crate::pet_lines::start(app.store.clone(), app.paths.clone(), pack, cfg, api, app.instances.shell().to_string(), name)))
}

#[derive(Deserialize)]
struct LinesActiveQ {
    /// `pack` / `pack:<id>` / `user:<id>`；null = 回到包里默认那套
    id: Option<String>,
}

async fn pets_lines_active(State(app): State<App>, Path((source, id)): Path<(String, String)>, Json(q): Json<LinesActiveQ>) -> R<StatusCode> {
    let pack = pet_pack(&app, &source, &id).await?;
    crate::pet_linesets::set_active(&app.store, &pack, q.id.as_deref())?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct LinesRenameQ {
    name: String,
}

async fn pets_lines_rename(State(app): State<App>, Path((source, id, set)): Path<(String, String, String)>, Json(q): Json<LinesRenameQ>) -> R<StatusCode> {
    let pack = pet_pack(&app, &source, &id).await?;
    crate::pet_linesets::rename(&app.store, &pack, &set, &q.name)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn pets_lines_delete(State(app): State<App>, Path((source, id, set)): Path<(String, String, String)>) -> R<StatusCode> {
    let pack = pet_pack(&app, &source, &id).await?;
    crate::pet_linesets::remove(&app.store, &pack, &set)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct LinesExportQ {
    /// 逗号分隔的几套；不给 = 自己的全部
    #[serde(default)]
    ids: String,
}

/// 导出一套或几套台词（JSON 文件下载）。从其他电脑导入宠物时也用它取那台电脑上自己的几套
async fn pets_lines_export(State(app): State<App>, Path((source, id)): Path<(String, String)>, Query(q): Query<LinesExportQ>) -> R<Response> {
    let pack = pet_pack(&app, &source, &id).await?;
    let ids: Vec<String> = q.ids.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
    let v = crate::pet_linesets::export(&app.store, &pack, &ids)?;
    let body = serde_json::to_vec_pretty(&v).map_err(|e| LocalError::from(anyhow::Error::from(e)))?;
    let file = format!("{}-lines.json", pack.id);
    Ok(Response::builder()
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .header(axum::http::header::CONTENT_DISPOSITION, format!("attachment; filename=\"{file}\""))
        .header(axum::http::header::CACHE_CONTROL, "no-store")
        .body(axum::body::Body::from(body))
        .map_err(anyhow::Error::from)?)
}

#[derive(Deserialize)]
struct LinesImportQ {
    /// 导出的文件内容
    file: Value,
    #[serde(default)]
    activate: bool,
}

async fn pets_lines_import(State(app): State<App>, Path((source, id)): Path<(String, String)>, Json(q): Json<LinesImportQ>) -> R<Json<Value>> {
    let pack = pet_pack(&app, &source, &id).await?;
    let added = crate::pet_linesets::import(&app.store, &pack, &q.file, q.activate)?;
    Ok(Json(json!({ "added": added })))
}

/// 现在用的那只宠物（全局一只）：清单、大小、开关、生成的台词
async fn pets_current(State(app): State<App>) -> Json<Value> {
    let home = app.paths.home.clone();
    let store = app.store.clone();
    Json(tokio::task::spawn_blocking(move || crate::pets::current(&home, &store)).await.unwrap_or_default())
}

#[derive(Deserialize)]
struct VersionQ {
    #[serde(default)]
    since: Option<u64>,
}

/// 宠物相关的东西变了没有：带 `since` 时等到变了（最多 25 秒）再回。页面据此马上换上新设置、新宠物、新台词
async fn pets_version(Query(q): Query<VersionQ>) -> Json<Value> {
    let v = match q.since {
        Some(since) if since == crate::pets::ver() => crate::pets::wait_change(since, std::time::Duration::from_secs(25)).await,
        _ => crate::pets::ver(),
    };
    Json(json!({ "ver": v }))
}

#[derive(Deserialize)]
struct GenModelsQ {
    via: String,
    #[serde(default)]
    profile: String,
}

/// 生成台词能选的模型：Claude Code / Codex 当前登录（或配置的服务商）给的列表和各自的思考等级
async fn pets_gen_models(State(app): State<App>, Query(q): Query<GenModelsQ>) -> R<Json<Value>> {
    // 按选的账号 / 配置列（和草稿页一样）
    Ok(Json(app.chat.draft_models(&q.via, &q.profile).await?))
}

#[derive(Deserialize)]
struct DraftQ {
    #[serde(default)]
    agent: String,
    #[serde(default)]
    workdir: String,
    #[serde(default)]
    q: String,
    /// Claude Code 账号 / Codex 配置的 ID（空 = 默认的那个）
    #[serde(default)]
    profile: String,
}

/// 草稿页（新会话还没建）：选模型用的列表（那台电脑上的 Claude Code / Codex 自己的，按选的账号 / 配置），
/// 加上上次在看看里选的（`last`）
async fn draft_models(State(app): State<App>, Query(q): Query<DraftQ>) -> R<Json<Value>> {
    Ok(Json(app.chat.draft_models(&q.agent, &q.profile).await?))
}

#[derive(Deserialize)]
struct ModelMemoryReq {
    agent: String,
    #[serde(default)]
    profile: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
}

/// 草稿页点过模型菜单、开了会话：记下这次选的（空 = 默认），下次新建时预先选好
async fn draft_model_memory(State(app): State<App>, Json(b): Json<ModelMemoryReq>) -> R<Json<Value>> {
    app.chat.draft_remember(&b.agent, &b.profile, b.model.as_deref(), b.effort.as_deref())?;
    Ok(Json(json!({ "ok": true })))
}

/// 新建会话页上次选的工具（`claude` / `codex` / `agy`）+ 是不是在终端里跑：记在这台电脑上，手机、别的浏览器打开都一样
const DRAFT_LAUNCH_KEY: &str = "draft.last_launch";

#[derive(Serialize, Deserialize)]
struct DraftLaunch {
    launch: String,
    #[serde(default)]
    term: bool,
}

async fn draft_launch(State(app): State<App>) -> R<Json<Value>> {
    let v: Option<DraftLaunch> = app.store.get(DRAFT_LAUNCH_KEY).ok().flatten();
    Ok(Json(json!({ "last": v })))
}

async fn put_draft_launch(State(app): State<App>, Json(b): Json<DraftLaunch>) -> R<Json<Value>> {
    if !["claude", "codex", "agy"].contains(&b.launch.as_str()) {
        return Err(LocalError::invalid("launch", "invalid"));
    }
    app.store.set(DRAFT_LAUNCH_KEY, &b)?;
    Ok(Json(json!({ "ok": true })))
}

/// 草稿页：`/`、`$` 提示的命令、技能
async fn draft_commands(State(app): State<App>, Query(q): Query<DraftQ>) -> R<Json<Value>> {
    Ok(Json(app.chat.draft_commands(&q.agent, &q.workdir).await?))
}

/// 草稿页：`@` 提示的文件
async fn draft_mentions(State(app): State<App>, Query(q): Query<DraftQ>) -> R<Json<Value>> {
    Ok(Json(app.chat.draft_mentions(&q.workdir, &q.q).await?))
}

/// 同一账户的其他电脑（“从其他电脑导入”宠物用）。“只看本机”时界面不显示其他电脑，但导入宠物是自己点的，照样列出来
async fn pets_devices(State(app): State<App>) -> R<Json<Value>> {
    let Some(me) = app.account.session().map(|s| s.device_id) else {
        return Ok(Json(json!({ "items": [] })));
    };
    let d = app.outbound.devices(&app.account, false).await?;
    let v = serde_json::to_value(&d).unwrap_or_default();
    let items: Vec<Value> = v["items"].as_array().into_iter().flatten().filter(|x| x["id"].as_str() != Some(me.as_str())).cloned().collect();
    Ok(Json(json!({ "items": items })))
}

/// 另一台电脑上装了哪些宠物：经这台电脑到那台的连接去问（只看本机时页面的请求不会转给别的电脑）
async fn pets_device_list(State(app): State<App>, Path(device): Path<String>) -> R<Json<Value>> {
    Ok(Json(crate::pet_transfer::remote_list(&app, &device).await?))
}

/// 桌面宠物（`desk_pet`）：桌面应用开着宠物窗口没有、主窗口在看哪个对话、宠物在哪块屏幕。
/// `?since=<seq>`：等到变了（最多 25 秒）再回——宠物换屏幕、网页宠物来打招呼要马上反应
#[derive(Deserialize)]
struct DesktopDownloadStartReq {
    url: String,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    device: Option<String>,
    #[serde(default)]
    shared: Option<String>,
}

async fn desktop_downloads_list(Extension(access): Extension<Access>) -> R<Json<Value>> {
    if !access.is_local() {
        return Err(LocalError::new("FORBIDDEN"));
    }
    Ok(Json(json!({ "items": crate::downloads::list(), "pinned_device_downloads": true })))
}

async fn desktop_downloads_start(Extension(access): Extension<Access>, Json(req): Json<DesktopDownloadStartReq>) -> R<Json<Value>> {
    if !access.is_local() {
        return Err(LocalError::new("FORBIDDEN"));
    }
    let base = crate::ui_url();
    let item = crate::downloads::start(base.as_deref(), req.url, req.filename, req.device, req.shared)?;
    Ok(Json(serde_json::to_value(item).unwrap_or_default()))
}

async fn desktop_downloads_clear(Extension(access): Extension<Access>) -> R<StatusCode> {
    if !access.is_local() {
        return Err(LocalError::new("FORBIDDEN"));
    }
    crate::downloads::clear_finished();
    Ok(StatusCode::NO_CONTENT)
}

async fn desktop_downloads_cancel(Extension(access): Extension<Access>, Path(id): Path<String>) -> R<StatusCode> {
    if !access.is_local() {
        return Err(LocalError::new("FORBIDDEN"));
    }
    crate::downloads::cancel(&id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn desktop_downloads_retry(Extension(access): Extension<Access>, Path(id): Path<String>) -> R<Json<Value>> {
    if !access.is_local() {
        return Err(LocalError::new("FORBIDDEN"));
    }
    let base = crate::ui_url();
    let item = crate::downloads::retry(base.as_deref(), &id)?;
    Ok(Json(serde_json::to_value(item).unwrap_or_default()))
}

async fn desktop_downloads_reveal(Extension(access): Extension<Access>, Path(id): Path<String>) -> R<StatusCode> {
    if !access.is_local() {
        return Err(LocalError::new("FORBIDDEN"));
    }
    crate::downloads::reveal(&id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn desktop_downloads_open(Extension(access): Extension<Access>, Path(id): Path<String>) -> R<StatusCode> {
    if !access.is_local() {
        return Err(LocalError::new("FORBIDDEN"));
    }
    crate::downloads::open_file(&id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn desktop_downloads_remove(Extension(access): Extension<Access>, Path(id): Path<String>) -> R<StatusCode> {
    if !access.is_local() {
        return Err(LocalError::new("FORBIDDEN"));
    }
    crate::downloads::remove(&id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn desk_pet_get(Extension(access): Extension<Access>, Query(q): Query<VersionQ>) -> Json<Value> {
    let s = match q.since {
        Some(since) if since == crate::desk_pet::get().seq => crate::desk_pet::wait_change(since, std::time::Duration::from_secs(25)).await,
        _ => crate::desk_pet::get(),
    };
    let mut v = desk_view(&s);
    // 是不是这台电脑上打开的（网页宠物只和同一台电脑上的桌面宠物互动）
    v["here"] = json!(access.is_local());
    Json(v)
}

pub(super) fn desk_view(s: &crate::desk_pet::State) -> Value {
    let k = |i: usize| s.screens.get(i).map(|x| if x.scale > 0.0 { x.scale } else { 1.0 }).unwrap_or(1.0);
    // 每块屏幕左右还有没有屏幕（宠物能不能走过去）
    let edges: Vec<Value> = s
        .screens
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let near = |right: bool| s.screens.iter().enumerate().any(|(j, b)| j != i && b.y < a.y + a.h && b.y + b.h > a.y && if right { (b.x - (a.x + a.w)).abs() < 8.0 } else { (b.x + b.w - a.x).abs() < 8.0 });
            json!({ "left": near(false), "right": near(true), "w": a.w / k(i), "h": a.h / k(i) })
        })
        .collect();
    let now = crate::util::system_ms();
    let peer = s.peer.as_ref().filter(|p| now - p.at < 15_000);
    // 桌面宠物在屏幕上的位置（物理像素，人物中心）：网页宠物转过去看它
    let me = s.hit.zip(s.screens.get(s.owner)).map(|([x, y, w, h], a)| {
        let k = k(s.owner);
        json!({ "x": a.x + (x + w / 2.0) * k, "y": a.y + (y + h / 2.0) * k })
    });
    json!({ "running": crate::desk_pet::running(), "focus": s.focus, "owner": s.owner, "entry": s.entry, "screens": edges, "peer": peer, "chat": s.chat, "note": s.note, "open": s.open, "pos": me, "hot": s.hot, "grabKey": crate::desk_pet::grab_key(), "seq": s.seq })
}

#[derive(Deserialize)]
struct DeskExit {
    screen: usize,
    x: f64,
    y: f64,
    /// 走出去的那边；拖过去放下的没有
    side: Option<String>,
    /// 离底边多高（CSS 像素）：拖过去放下的按松手的位置，走过去的保持原来的高度
    bottom: Option<f64>,
}

#[derive(Deserialize)]
struct DeskPeerQ {
    /// 网页宠物在屏幕上的位置（物理像素）
    x: f64,
    y: f64,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct DeskChatQ {
    from: String,
    key: String,
    #[serde(default)]
    reply: bool,
}

#[derive(Deserialize)]
struct DeskPetQ {
    /// 宠物窗口报的框；`null` = 藏起来了
    #[serde(default, deserialize_with = "some_value")]
    hit: Option<Option<[f64; 4]>>,
    focus: Option<String>,
    grab: Option<bool>,
    /// 头上的气泡能点
    tap: Option<bool>,
    /// 桌面宠物右键菜单：打开宠物设置（主窗口会被叫出来）
    settings: Option<bool>,
    /// 宠物走出 / 被拖出了它所在的屏幕
    exit: Option<DeskExit>,
    /// 网页里的宠物报到（同一台电脑上、页面在前台）
    peer: Option<DeskPeerQ>,
    /// 宠物之间说了一句
    chat: Option<DeskChatQ>,
    /// 主窗口：让桌面宠物报一条会话提醒
    note: Option<DeskNoteQ>,
    /// 桌面宠物：点了提醒气泡，打开这个会话
    open: Option<String>,
}

#[derive(Deserialize)]
struct DeskNoteQ {
    kind: String,
    #[serde(default)]
    title: String,
    id: String,
}

fn some_value<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

async fn desk_pet_put(State(app): State<App>, Extension(access): Extension<Access>, Json(q): Json<DeskPetQ>) -> Json<Value> {
    // 只有这台电脑上的窗口能改（远程打开的页面不该挪桌面上的宠物）
    if !access.is_local() {
        return Json(desk_view(&crate::desk_pet::get()));
    }
    // 只接受本机存在的会话作为 focus，避免共享电脑/远程电脑的会话把本机桌面宠物替换成对方的宠物
    let focus = q.focus.and_then(|f| {
        if f.is_empty() {
            Some(None)
        } else if f.len() <= 100 && app.store.instance(&f).ok().flatten().is_some() {
            Some(Some(f))
        } else {
            None
        }
    });
    let s = crate::desk_pet::update(|s| {
        if let Some(h) = q.hit {
            s.hit = h.filter(|r| r.iter().all(|v| v.is_finite()));
        }
        if let Some(f) = focus {
            s.focus = f;
        }
        if let Some(g) = q.grab {
            s.grab = g;
        }
        if let Some(t) = q.tap {
            s.tap = t;
        }
        if q.settings == Some(true) {
            let seq = s.open.as_ref().map_or(0, |x| x.seq) + 1;
            s.open = Some(crate::desk_pet::Note { kind: "settings".into(), seq, at: crate::util::system_ms(), ..Default::default() });
        }
        if let Some(e) = q.exit.filter(|e| e.screen == s.owner && e.x.is_finite() && e.y.is_finite()) {
            let seq = s.entry.as_ref().map_or(0, |x| x.seq) + 1;
            match crate::desk_pet::handoff(&s.screens, e.screen, e.x, e.y, e.side.as_deref()) {
                Some((i, x, y)) => {
                    s.owner = i;
                    s.hit = None;
                    let y = if e.side.is_some() { e.bottom.unwrap_or(y) } else { y };
                    // 走过来的接着往里走
                    let walk = e.side.as_deref().map(|d| d.to_string());
                    s.entry = Some(crate::desk_pet::Entry { x, y, walk, seq });
                }
                None => {
                    // 那边没有屏幕：贴着边放回来，往回走
                    let w = s.screens.get(e.screen).map(|a| a.w / if a.scale > 0.0 { a.scale } else { 1.0 }).unwrap_or(0.0);
                    let x = e.x.clamp(40.0, (w - 40.0).max(40.0));
                    let back = e.side.as_deref().map(|d| if d == "left" { "right" } else { "left" }.to_string());
                    s.entry = Some(crate::desk_pet::Entry { x, y: e.bottom.unwrap_or(0.0), walk: back, seq });
                }
            }
        }
        if let Some(p) = q.peer.filter(|p| p.x.is_finite() && p.y.is_finite()) {
            s.peer = Some(crate::desk_pet::Peer { x: p.x, y: p.y, name: p.name.chars().take(40).collect(), at: crate::util::system_ms() });
        }
        if let Some(c) = q.chat.filter(|c| matches!(c.from.as_str(), "web" | "desk") && c.key.len() <= 40) {
            let seq = s.chat.as_ref().map_or(0, |x| x.seq) + 1;
            s.chat = Some(crate::desk_pet::Chat { from: c.from, key: c.key, reply: c.reply, seq });
        }
        if let Some(n) = q.note.filter(|n| matches!(n.kind.as_str(), "done" | "failed" | "attn") && n.id.len() <= 100) {
            let seq = s.note.as_ref().map_or(0, |x| x.seq) + 1;
            s.note = Some(crate::desk_pet::Note { kind: n.kind, title: n.title.chars().take(80).collect(), id: n.id, seq, at: crate::util::system_ms() });
        }
        if let Some(id) = q.open.as_ref().filter(|id| id.len() <= 100) {
            let seq = s.open.as_ref().map_or(0, |x| x.seq) + 1;
            s.open = Some(crate::desk_pet::Note { id: id.clone(), seq, at: crate::util::system_ms(), ..Default::default() });
        }
    });
    if q.open.is_some() || q.settings == Some(true) {
        crate::desk_pet::opened();
    }
    let mut v = desk_view(&s);
    v["here"] = json!(true);
    Json(v)
}

async fn instance_pet(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let row = app.store.instance(&id)?.ok_or_else(LocalError::not_found)?;
    let home = app.paths.home.clone();
    let store = app.store.clone();
    Ok(Json(tokio::task::spawn_blocking(move || { let _ = &row; crate::pets::current(&home, &store) }).await.unwrap_or_default()))
}

async fn instance_pet_file(State(app): State<App>, Path((id, source, pid, name)): Path<(String, String, String, String)>) -> R<Response> {
    app.store.instance(&id)?.ok_or_else(LocalError::not_found)?;
    crate::pets::serve(app.paths.home.clone(), source, pid, name).await
}
