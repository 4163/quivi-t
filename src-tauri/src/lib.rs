pub mod archives;
pub mod commands;
pub mod config;
pub mod formats;
pub mod ico;
pub mod image_import;
pub mod library;
pub mod models;
pub mod network;
pub mod platform;
pub mod protocol;
pub mod utils;
pub mod windows;

#[cfg(test)]
#[path = "tests/fs_fixtures.rs"]
mod fs_fixtures;

use std::sync::{Mutex, RwLock};
use tauri::{Emitter, Manager};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let startup = crate::config::load_startup_config();
    // Single instance defaults to true unless config opts out. Forced true under E2E suite.
    let single_instance = if crate::config::is_e2e_suite() {
        true
    } else {
        startup
            .config
            .frontend_data
            .get("single_instance")
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
    };
    let cache_mb = startup.config.archive_cache_mb.unwrap_or(128);
    eprintln!("[QuiviT] config: {}", startup.source_description);

    let mut builder = tauri::Builder::default();

    if single_instance {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            windows::restore_from_tray(app);
            if let Some(main_window) = app.get_webview_window("main") {
                let path_arg = argv
                    .iter()
                    .skip(1)
                    .filter(|arg| !arg.starts_with('-'))
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("|");
                if !path_arg.is_empty() {
                    let _ = main_window.emit("single-instance-open", path_arg);
                }
            }
        }));
    }

    builder = builder
        .manage(RwLock::new(archives::ArchiveCache::new(cache_mb)))
        .manage(Mutex::new(commands::watchers::WatcherState::new()))
        .manage(crate::network::DownloadCancelFlag::new())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            // Build the main window in Rust, not tauri.conf.json. That keeps
            // window setup in one path and applies the shell background before
            // first paint.
            let main_builder = tauri::WebviewWindowBuilder::new(
                app,
                "main",
                tauri::WebviewUrl::App("index.html".into()),
            )
            .title("QuiviT")
            .inner_size(windows::MAIN_INITIAL_W, windows::MAIN_INITIAL_H)
            .min_inner_size(windows::MAIN_MIN_W, windows::MAIN_MIN_H)
            .visible(false)
            .devtools(true)
            .general_autofill_enabled(false);
            #[cfg(windows)]
            let main_builder = main_builder.disable_drag_drop_handler();
            let main_window = main_builder.build().expect("failed to build main window");

            #[cfg(windows)]
            platform::drop::install(&main_window).map_err(std::io::Error::other)?;
            #[cfg(windows)]
            platform::context_menu::install(&main_window).map_err(std::io::Error::other)?;

            windows::apply_shell_background(&main_window, &startup.config);
            platform::icons::warmup();
            crate::commands::registry::spawn_launch_previews_sync(app.handle().clone());

            crate::archives::acquire_temp_lock();
            let app_handle = app.handle().clone();
            let config_path = startup.config_path;
            std::thread::spawn(move || {
                crate::commands::watchers::spawn_config_file_watcher_for_path(
                    app_handle.clone(),
                    config_path,
                );
                crate::commands::watchers::spawn_library_watcher(app_handle);
                crate::archives::cleanup_orphaned_temp_dirs();
                #[cfg(windows)]
                let _ = crate::library::cleanup_abandoned_captures();
            });

            Ok(())
        });

    builder = builder.invoke_handler(tauri::generate_handler![
        commands::directory::read_directory,
        commands::directory::find_directory_metadata,
        commands::archives::list_archive,
        commands::archives::drop_archive_cache,
        commands::archives::prefetch_archive_entries,
        commands::config::load_config,
        commands::config::get_config_dir,
        commands::config::get_active_config_info,
        commands::config::open_active_config_dir,
        commands::config::open_config_dir,
        commands::config::get_local_data_dir,
        commands::config::open_local_data_dir,
        commands::config::save_config,
        commands::windows::open_options,
        commands::windows::open_workspace_window,
        commands::windows::close_workspace_window,
        commands::windows::set_workspace_title,
        commands::windows::fit_options_window,
        commands::windows::open_metadata_window,
        commands::windows::fit_metadata_window,
        commands::directory::get_drives,
        commands::watchers::watch_directory,
        commands::shell::open_in_explorer,
        commands::directory::get_path_kind,
        commands::directory::get_file_sizes,
        commands::directory::read_text_file,
        commands::directory::write_text_file,
        commands::shell::get_default_dir,
        commands::archives::get_ico_frames,
        commands::archives::get_archive_ico_frames,
        commands::icons::get_native_icon,
        commands::icons::invalidate_native_icon_cache,
        commands::registry::get_format_status,
        commands::registry::sync_preview_associations,
        commands::registry::apply_associations,
        commands::registry::unregister_associations,
        commands::shell::get_initial_args,
        commands::windows::show_window,
        commands::windows::hide_to_tray,
        commands::windows::cancel_deferred_context_menu,
        commands::windows::update_theme,
        commands::shell::pick_folder,
        commands::animation::check_is_animated,
        commands::animation::check_media_audio,
        commands::archives::resolve_archive_temp_origin,
        commands::network::fetch_text,
        commands::network::fetch_extractor_text,
        commands::network::fetch_bytes,
        commands::network::download_to_file,
        commands::library::get_library_dir,
        commands::library::get_default_library_dir,
        commands::library::move_library,
        commands::library::library_move_in_progress,
        commands::watchers::rebind_library_watcher,
        commands::directory::create_placeholder_files,
        commands::directory::remove_file,
        commands::directory::remove_directory,
        commands::directory::read_library_tree,
        commands::network::cancel_download,
        commands::network::verify_image_magic,
        commands::animation::scan_container_max_width,
        commands::animation::cancel_width_scan,
        commands::animation::scan_container_dimensions,
        commands::animation::cancel_dims_scan,
        commands::animation::probe_media_dimensions,
        #[cfg(windows)]
        commands::drop::enable_native_drop,
        #[cfg(windows)]
        commands::drop::describe_drop,
        #[cfg(windows)]
        commands::drop::release_drop,
        #[cfg(windows)]
        commands::drop::save_dropped_image
    ]);

    crate::protocol::register_quivit_protocol(builder)
        .on_window_event(|window, event| {
            if window.label() == "main" && matches!(event, tauri::WindowEvent::Destroyed) {
                windows::close_secondary_windows(window.app_handle());
                #[cfg(windows)]
                {
                    platform::context_menu::shutdown();
                    platform::drop::shutdown();
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            if let tauri::RunEvent::Exit = event {
                crate::config::apply_pending_config_to_disk();
                if let Some(cache) =
                    app_handle.try_state::<std::sync::RwLock<archives::ArchiveCache>>()
                {
                    if let Ok(mut guard) = cache.write() {
                        guard.drop_all_archives();
                    }
                }
                crate::protocol::clear_tiff_cache();
                crate::archives::cleanup_current_temp_dir();
            }
        });
}
