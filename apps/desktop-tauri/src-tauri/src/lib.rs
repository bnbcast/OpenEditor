mod commands;
mod mcp;
mod menu;
mod openfiles;
mod paths;
mod window_state;

use tauri::Manager as _;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // NOTE: `.build(...)` + `app.run(...)` (instead of the template's
    // `.run(tauri::generate_context!())`) so RunEvent::ExitRequested can be
    // intercepted for the unsaved-changes guard + bounded teardown
    // (see `commands::window` module docs, wiring step 4).
    let app = tauri::Builder::default()
        // Single-instance must be registered FIRST: its `init` callback runs
        // instead of building a second app instance when another copy of
        // OpenEditor is already running. Second-launch argv paths (Windows
        // file association on an already-running instance) are resolved
        // against the second process's cwd, queued, emitted, and the
        // existing `main` window is shown/focused when nothing was queued
        // (per `openfiles.rs` module docs).
        .plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
            let raw: Vec<String> = argv
                .iter()
                .skip(1)
                .map(|p| {
                    let path = std::path::Path::new(p);
                    if path.is_absolute() {
                        p.clone()
                    } else {
                        std::path::PathBuf::from(&cwd)
                            .join(path)
                            .to_string_lossy()
                            .into_owned()
                    }
                })
                .collect();
            let fresh = openfiles::enqueue(&raw);
            openfiles::emit_opened(app, &fresh);
            if fresh.is_empty() {
                let _ = commands::window::focus_main_window(app);
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_shell::init())
        // Managed states required by command modules (each module header
        // names its type; all implement `Default`):
        // - ffmpeg::export_start/export_cancel -> FfmpegJobs
        // - export_pipe::*                       -> ExportPipeJobs
        // - plughost::plughost_ui_spawn/kill     -> PlughostState
        // - plughost_live::plughost_live_*       -> PlughostLiveState
        // - segments::segment_spawn/cancel/join  -> SegmentState
        // - export_segments::export_segments_*   -> ExportSegmentsState
        // - export_probe::export_* (staged audio) -> ExportProbeState
        // (services::LanguageState and system/render_cache/project state
        // are on-disk/statics, not Tauri-managed state.)
        .manage(commands::ffmpeg::FfmpegJobs::default())
        .manage(commands::export_pipe::ExportPipeJobs::default())
        .manage(commands::plughost::PlughostState::default())
        .manage(commands::plughost_live::PlughostLiveState::default())
        .manage(commands::segments::SegmentState::default())
        .manage(commands::export_segments::ExportSegmentsState::default())
        .manage(commands::export_probe::ExportProbeState::default())
        // Native application menu (`menu.rs`); renderer actions are
        // re-emitted as the `menu://action` event by `handle_menu_event`.
        .menu(menu::build_menu)
        .on_menu_event(|app, event| {
            let _ = menu::handle_menu_event(app, event.id().0.as_str());
        })
        // Unsaved-changes close guard, builder-wide variant (window.rs
        // wiring option (a); covers aux windows created after startup).
        // Only `main` is guarded; aux windows close freely, and a window
        // that already passed the guard (`is_force_close`) finishes
        // closing. The async guard runs via spawn because this closure is
        // synchronous and must `prevent_close()` first.
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let label = window.label().to_string();
                if label != "main" || commands::window::is_force_close(&label) {
                    return;
                }
                api.prevent_close();
                if let Some(webview) = window.app_handle().get_webview_window(&label) {
                    // Detached by design: this sync callback cannot await
                    // the guard (renderer query + dialog), and dropping the
                    // JoinHandle detaches rather than cancels the task. The
                    // guard returns () and handles/logs its own failures.
                    let _detached = tauri::async_runtime::spawn(async move {
                        commands::window::handle_close_requested(webview).await;
                    });
                }
            }
        })
        .setup(|app| {
            let handle = app.handle().clone();

            // Crash hook first (system.rs): appends panics as JSON lines to
            // <app_data_dir>/crashes/crash.log, local-only, no network.
            // Must be called exactly once (stacks hooks otherwise).
            match handle.path().app_data_dir() {
                Ok(data_dir) => commands::system::install_crash_hook(&data_dir),
                Err(error) => {
                    eprintln!("[crash] app_data_dir unavailable, crash hook not installed: {error}");
                }
            }

            // MCP loopback server (mcp.rs): binds 127.0.0.1:0, writes the
            // endpoint file, spawns the accept thread. (Port/token are
            // discoverable via the endpoint file / `mcp_get_status`.)
            // On bind/local_addr failure `start_mcp_server` returns None
            // (already logged); continue without MCP so the app still launches.
            match mcp::start_mcp_server(handle.clone()) {
                Some((_port, _token)) => {}
                None => {
                    eprintln!("[mcp] MCP server failed to start; continuing without MCP");
                }
            }

            // Watch-folder poller (media.rs): idempotent; watch_* commands
            // also start it lazily.
            commands::media::start_watch_poller(handle.clone());

            // Ingest proxy queue (ingest.rs): idempotent; restores persisted
            // jobs at launch so interrupted proxies/copies resume without
            // waiting for a project to open. Every ingest_* command also
            // restores lazily.
            commands::ingest::start_ingest_queue(handle.clone());

            // Main-window state persistence (window_state.rs): restore the
            // saved geometry/maximized flag onto the config-created `main`
            // window, then install the persistence listeners. No commands
            // are registered for this module (backend-only).
            let (width, height, position) = window_state::initial_bounds(app.handle());
            if let Some(main) = app.get_webview_window("main") {
                if let Some((x, y)) = position {
                    let _ = main.set_position(tauri::Position::Physical(
                        tauri::PhysicalPosition::new(x, y),
                    ));
                }
                let _ = main.set_size(tauri::Size::Physical(tauri::PhysicalSize::new(
                    width, height,
                )));
                if window_state::load_state(app.handle())
                    .map(|state| state.maximized)
                    .unwrap_or(false)
                {
                    let _ = main.maximize();
                }
            }
            window_state::install_window_state_persistence(app.handle());

            // OS-opened files from this process's argv (Windows file
            // association first launch): queue first (the webview may not
            // be listening yet), then emit best-effort; the frontend pull
            // command `openfiles_take_queued` is the reliable channel.
            let fresh = openfiles::enqueue(&openfiles::initial_argv_paths());
            openfiles::emit_opened(app.handle(), &fresh);

            Ok(())
        })
        // =====================================================================
        // COMMAND REGISTRATION -- SINGLE HANDLER (Tauri 2 constraint)
        //
        // Every `#[tauri::command]` from all modules MUST be in this one
        // `generate_handler![...]` list. Do NOT create a second
        // `generate_handler!` / `.invoke_handler(...)` elsewhere.
        //
        // `cloud_fetch` is registered ONCE, from `commands::cloud` (the
        // functional T22 implementation). `commands::system::cloud_fetch`
        // (T13 stub, same command name) is deliberately NOT listed here:
        // duplicate command names panic at registration (see cloud.rs).
        // =====================================================================
        .invoke_handler(tauri::generate_handler![
            commands::ping,
            // commands::assets (asset: protocol scope grants)
            commands::assets::asset_allow_directory,
            commands::assets::asset_allow_file,
            // commands::aurora (creation renderer parity stubs)
            commands::aurora::aurora_probe,
            commands::aurora::aurora_render_preview,
            commands::aurora::aurora_start_preview_session,
            commands::aurora::aurora_cancel_preview_session,
            commands::aurora::aurora_start_sequence_session,
            commands::aurora::aurora_cancel_sequence_session,
            // commands::cloud (BYOK proxy; replaces system stub, see above)
            commands::cloud::cloud_fetch,
            // commands::export_args (default-path ffmpeg argv builder)
            commands::export_args::export_build_args,
            // commands::export_pipe (ffmpeg stdin frame pipe)
            commands::export_pipe::export_start_pipe,
            commands::export_pipe::export_write_frame,
            commands::export_pipe::export_end_input,
            commands::export_pipe::export_cancel_pipe,
            // commands::export_segments (parallel segment-export sessions)
            commands::export_segments::export_segments_start,
            commands::export_segments::export_segments_init,
            commands::export_segments::export_segments_next,
            commands::export_segments::export_segments_complete_segment,
            commands::export_segments::export_segments_audio_chunk,
            commands::export_segments::export_segments_audio_finish,
            commands::export_segments::export_segments_fail,
            commands::export_segments::export_segments_cancel,
            commands::export_segments::export_segments_join,
            // commands::export_probe (export probes + staged audio, T88)
            commands::export_probe::export_probe_source,
            commands::export_probe::export_probe_gop_types,
            commands::export_probe::export_probe_audio_source,
            commands::export_probe::export_encode_dolby_audio,
            commands::export_probe::export_write_audio_wav,
            commands::export_probe::export_write_audio_chunk,
            commands::export_probe::export_finish_audio,
            commands::export_probe::export_prepare_audio_copy,
            commands::export_probe::export_copy_run,
            // commands::ffmpeg (sidecar export jobs)
            commands::ffmpeg::probe_hardware,
            commands::ffmpeg::export_start,
            commands::ffmpeg::export_cancel,
            // commands::fonts (WOFF2 Brotli decompression, T68)
            commands::fonts::fonts_brotli_decompress,
            // commands::fs (filesystem + dialogs; see FS_COMMANDS)
            commands::fs::fs_open_dialog,
            commands::fs::fs_save_dialog,
            commands::fs::fs_show_open_dialog,
            commands::fs::fs_pick_files,
            commands::fs::fs_pick_project,
            commands::fs::fs_read_file,
            commands::fs::fs_read_file_bytes,
            commands::fs::fs_read_file_text,
            commands::fs::fs_write_file,
            commands::fs::fs_write_file_text,
            commands::fs::fs_stat,
            commands::fs::fs_readdir,
            commands::fs::fs_mkdir,
            commands::fs::fs_remove,
            commands::fs::fs_rename,
            commands::fs::fs_exists,
            commands::fs::fs_temp_dir,
            commands::fs::fs_temp_file_path,
            commands::fs::fs_release_temp,
            commands::fs::fs_copy_file,
            commands::fs::fs_show_item_in_folder,
            commands::fs::fs_reveal_in_folder,
            commands::fs::fs_open_write,
            commands::fs::fs_write_chunk,
            commands::fs::fs_close_write,
            commands::fs::fs_abort_write,
            commands::fs::fs_lock_project,
            commands::fs::fs_unlock_project,
            // commands::media (browse / probe / ingest / watch folders)
            commands::media::media_places,
            commands::media::media_list,
            commands::media::probe_media,
            commands::media::media_thumbnail,
            commands::media::ingest_stat,
            commands::media::ingest_read_bytes,
            commands::media::watch_list,
            commands::media::watch_add,
            commands::media::watch_remove,
            commands::media::watch_set_enabled,
            commands::media::watch_folders_update,
            commands::media::watch_folders_pick_output,
            commands::media::watch_folders_retry,
            commands::media::watch_folders_clear_finished,
            commands::media::watch_update,
            commands::media::watch_pick_output,
            commands::media::watch_retry,
            commands::media::watch_clear_finished,
            commands::media::media_browser_filmstrip,
            commands::media::media_browser_preview,
            commands::media::media_browser_prepare_import,
            commands::media::media_browser_probe_clip,
            commands::media::media_browser_read_xmp,
            commands::media::media_browser_write_sidecar,
            // commands::media_ops (proxy/transcode/extract, fetch-url,
            // RAW still, native decode; no `.manage()` state, T343)
            commands::media_ops::media_generate_proxy,
            commands::media_ops::media_transcode,
            commands::media_ops::media_extract_audio_wav,
            commands::media_ops::media_fetch_url,
            commands::media_ops::media_develop_raw_still,
            commands::media_ops::media_native_probe,
            commands::media_ops::media_native_frame,
            commands::media_ops::media_native_stats,
            // commands::ingest (proxy queue + verified copy-to-project, T56)
            commands::ingest::ingest_resolve_folders,
            commands::ingest::ingest_proxy_enqueue,
            commands::ingest::ingest_proxy_list,
            commands::ingest::ingest_proxy_cancel,
            commands::ingest::ingest_proxy_retry_failed,
            commands::ingest::ingest_proxy_ack,
            commands::ingest::ingest_proxy_set_concurrency,
            commands::ingest::ingest_copy_to_project,
            commands::ingest::ingest_copy_enqueue,
            commands::ingest::ingest_pick_folder,
            commands::ingest::ingest_scan_folder,
            // commands::mcp_files (MCP file/app-info commands, T51)
            commands::mcp_files::mcp_app_info,
            commands::mcp_files::mcp_files_resolve,
            commands::mcp_files::mcp_files_resolve_files,
            commands::mcp_files::mcp_files_place_output,
            commands::mcp_files::mcp_get_policy,
            commands::mcp_files::mcp_set_policy,
            commands::mcp_files::mcp_test_connection,
            commands::mcp_files::mcp_get_client_status,
            // commands::onboarding (onboarding mirror + automation)
            commands::onboarding::onboarding_get_state,
            commands::onboarding::onboarding_set_state,
            commands::onboarding::onboarding_skip,
            commands::onboarding::onboarding_complete,
            commands::onboarding::onboarding_automation,
            commands::onboarding::automation_invoke,
            // commands::plughost (VST3 helper hosting)
            commands::plughost::plughost_helper_path,
            commands::plughost::plughost_scan,
            commands::plughost::plughost_describe,
            commands::plughost::plughost_probe,
            commands::plughost::plughost_render,
            commands::plughost::plughost_ui_spawn,
            commands::plughost::plughost_ui_kill,
            commands::plughost::plughost_unblock,
            commands::plughost::plughost_cancel,
            // commands::plughost_live (realtime plugin-insert sessions)
            commands::plughost_live::plughost_live_open,
            commands::plughost_live::plughost_live_send,
            commands::plughost_live::plughost_live_close,
            commands::plughost_live::plughost_live_stats,
            commands::plughost_live::plughost_live_set,
            // commands::plugins (installed effect-plugin folder store)
            commands::plugins::plugins_list,
            commands::plugins::plugins_put,
            commands::plugins::plugins_remove,
            commands::plugins::plugins_reveal_folder,
            commands::plugins::plugins_open_folder,
            commands::plugins::plugins_list_info,
            commands::plugins::plugins_set_enabled,
            // commands::project (project manager + segment-export windows)
            commands::project::project_estimate,
            commands::project::project_start,
            commands::project::project_cancel,
            commands::project::segment_export_start,
            commands::project::segment_export_cancel,
            // commands::render_cache
            commands::render_cache::rendercache_get_settings,
            commands::render_cache::rendercache_set_settings,
            commands::render_cache::rendercache_dir,
            commands::render_cache::rendercache_stats,
            commands::render_cache::rendercache_clear,
            commands::render_cache::render_cache_pick_scratch,
            commands::render_cache::render_cache_open,
            commands::render_cache::render_cache_put,
            commands::render_cache::render_cache_get,
            commands::render_cache::render_cache_delete,
            commands::render_cache::render_cache_list,
            commands::render_cache::render_cache_stat,
            // commands::rigging (Blender rigging; canonical names plus the
            // shortened aliases rigging_probe / rigging_rig)
            commands::rigging::rigging_probe_backend,
            commands::rigging::rigging_rig_humanoid_model,
            commands::rigging::rigging_probe,
            commands::rigging::rigging_rig,
            // commands::segments (parallel segment-export backend)
            commands::segments::segment_plan_check,
            commands::segments::segment_spawn,
            commands::segments::segment_cancel,
            // commands::services (keychain / language / fonts / samples / ...)
            commands::services::keychain_get_all,
            commands::services::keychain_get,
            commands::services::keychain_set,
            commands::services::keychain_delete,
            commands::services::keychain_clear,
            commands::services::language_get,
            commands::services::language_set,
            commands::services::fonts_list,
            commands::services::samples_list,
            commands::services::samples_get,
            commands::services::ollama_probe,
            commands::services::microphone_permission_status,
            commands::services::microphone_permission_request,
            commands::services::microphone_open_settings,
            // commands::system (crash / updater-disabled / cloud status;
            // cloud_fetch intentionally omitted here, see cloud above)
            commands::system::crash_report,
            commands::system::updater_status,
            commands::system::updater_download,
            commands::system::updater_install,
            commands::system::cloud_get_status,
            // commands::window (window controls + lifecycle guard replies)
            commands::window::win_minimize,
            commands::window::win_maximize_toggle,
            commands::window::win_close,
            commands::window::win_is_maximized,
            commands::window::win_start_dragging,
            commands::window::win_set_title,
            commands::window::lifecycle_reply,
            commands::window::lifecycle_flush_reply,
            commands::window::win_focus_main,
            commands::window::ui_show_load_error,
            // commands::windows_aux (linkedcomp-* / segment-* windows)
            commands::windows_aux::linkedcomp_open,
            commands::windows_aux::linkedcomp_close,
            commands::windows_aux::linked_comp_post,
            commands::windows_aux::segment_worker_open,
            commands::windows_aux::aux_destroy_all,
            // menu (localized native-menu rebuild on locale change +
            // Help > Open Source Licenses folder opener, menu.rs)
            menu::menu_set_labels,
            menu::open_licenses_dir,
            // mcp (loopback MCP server control commands)
            mcp::mcp_ready,
            mcp::mcp_respond,
            mcp::mcp_get_status,
            mcp::mcp_rotate_token,
            // openfiles (OS-opened files pull command)
            openfiles::openfiles_take_queued,
            // paths (app-data paths + Electron profile migration)
            paths::paths_info,
            paths::paths_migrate_from_electron,
        ])
        .build(tauri::generate_context!())
        .expect("error while running OpenEditor (openeditor-desktop)");

    app.run(|app_handle, event| {
        if let tauri::RunEvent::ExitRequested { api, .. } = event {
            // App-initiated quit (e.g. Cmd+Q / AppHandle::exit) while the
            // guarded `main` window still exists: route it through the
            // same unsaved-changes guard as a window close (window.rs
            // wiring step 4) and defer teardown until the confirmed close
            // destroys `main` and ExitRequested fires again. Bounded: the
            // guard itself times out its renderer queries (1.5 s / 8 s)
            // and fail-safes to prompting, so this cannot spin forever.
            commands::window::mark_quitting();
            match app_handle.get_webview_window("main") {
                Some(main) if !commands::window::is_force_close("main") => {
                    api.prevent_exit();
                    // Detached by design: this sync callback cannot await
                    // the guard (renderer query + dialog), and dropping the
                    // JoinHandle detaches rather than cancels the task. The
                    // guard returns () and handles/logs its own failures.
                    let _detached = tauri::async_runtime::spawn(async move {
                        commands::window::handle_close_requested(main).await;
                    });
                }
                _ => {
                    // Final exit: bounded teardown, then allow the exit
                    // (no `prevent_exit` here). `aux_destroy_all_windows`
                    // force-destroys linkedcomp-*/segment-* windows;
                    // `stop_mcp_server` drops pending tool-call senders,
                    // wakes the accept thread, and joins only that thread
                    // (per-connection threads are detached, never joined).
                    // `flush_pending` saves any geometry still inside the
                    // debounce window before teardown (no-op without `main`).
                    window_state::flush_pending(app_handle);
                    let _ = commands::windows_aux::aux_destroy_all_windows(app_handle);
                    mcp::stop_mcp_server();
                }
            }
        }
    });
}
