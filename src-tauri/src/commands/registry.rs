use crate::models::FormatStatus;

#[tauri::command(async)]
pub fn get_format_status() -> Vec<FormatStatus> {
    #[cfg(windows)]
    {
        crate::platform::associations::get_format_status()
    }
    #[cfg(not(windows))]
    {
        crate::formats::SUPPORTED_FORMATS
            .iter()
            .map(|fmt| FormatStatus {
                ext: fmt.ext.to_string(),
                name: fmt.name.to_string(),
                icon: fmt.icon.to_string(),
                category: fmt.category.to_string(),
                registered: false,
            })
            .collect()
    }
}

/// Spawns a background thread on startup to sync preview handlers. Ordinary
/// launches and stale staged helpers also re-stage the preview helper.
pub fn spawn_launch_previews_sync(app: tauri::AppHandle) {
    #[cfg(windows)]
    {
        if crate::config::is_e2e_suite() {
            return;
        }
        let roaming_dir = crate::commands::config::roaming_dir_path(&app);
        std::thread::spawn(move || {
            use crate::platform::associations::{
                lock_associations, notify_associations_changed, provision_format_icons,
                should_stage_on_launch, sync_preview_associations_impl, PreviewPreparation,
            };

            let mut preparation = match lock_associations() {
                Ok(guard) => guard,
                Err(err) => {
                    eprintln!("[previews] Launch sync warning: {err}");
                    return;
                }
            };
            if let Err(err) = provision_format_icons(&roaming_dir) {
                eprintln!("[previews] Icon preparation warning: {err}");
            }
            let args: Vec<_> = std::env::args_os().collect();
            let host = crate::platform::previews::resolve_previews_host_path();
            let mut proxy_verified = false;
            *preparation = if should_stage_on_launch(&args, &host) {
                match crate::platform::previews::ensure_previews_host() {
                    Ok(_) => {
                        proxy_verified = true;
                        PreviewPreparation::Ready
                    }
                    Err(err) => {
                        eprintln!("[previews] Staging notice: {err}");
                        PreviewPreparation::Failed(err)
                    }
                }
            } else {
                PreviewPreparation::Ready
            };
            match sync_preview_associations_impl(proxy_verified) {
                Ok(true) => notify_associations_changed(),
                Ok(false) => {}
                Err(err) => eprintln!("[previews] Launch sync warning: {err}"),
            }
        });
    }
    #[cfg(not(windows))]
    {
        let _ = app;
    }
}

/// Enables Explorer previews for active QuiviT associations when the
/// File Types page opens, using only the helper prepared at launch.
#[tauri::command(async)]
pub async fn sync_preview_associations() -> Result<(), String> {
    #[cfg(windows)]
    {
        if crate::config::is_e2e_suite() {
            return Ok(());
        }
        let changed = tauri::async_runtime::spawn_blocking(|| {
            let _guard = crate::platform::associations::lock_associations()?;
            crate::platform::associations::sync_preview_associations_impl(false)
        })
        .await
        .map_err(|err| format!("Preview repair worker failed: {err}"))??;

        if changed {
            crate::platform::associations::notify_associations_changed();
        }
        return Ok(());
    }

    #[cfg(not(windows))]
    return Err("File associations are only supported natively on Windows.".into());
}

#[tauri::command(async)]
pub async fn apply_associations(
    app: tauri::AppHandle,
    to_register: Vec<String>,
    to_unregister: Vec<String>,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        if crate::config::is_e2e_suite() || (to_register.is_empty() && to_unregister.is_empty()) {
            return Ok(());
        }
        let roaming_dir = crate::commands::config::roaming_dir_path(&app);
        return tauri::async_runtime::spawn_blocking(move || {
            use crate::platform::associations::{
                lock_associations, notify_associations_changed, register_associations_impl,
                unregister_associations_impl, PreviewPreparation,
            };

            let preparation = lock_associations()?;
            if to_register.iter().any(|extension| {
                crate::platform::previews::supports_extension(&extension.to_lowercase())
            }) {
                match &*preparation {
                    PreviewPreparation::Pending => {
                        return Err(
                            "Preview helper is still being prepared. Try saving again in a moment."
                                .into(),
                        );
                    }
                    PreviewPreparation::Failed(err) => return Err(err.clone()),
                    PreviewPreparation::Ready => {}
                }
            }
            let result = (|| {
                if !to_unregister.is_empty() {
                    unregister_associations_impl(to_unregister)?;
                }
                if !to_register.is_empty() {
                    register_associations_impl(&roaming_dir, to_register)?;
                }
                Ok(())
            })();
            // A failed batch can still have changed some registrations.
            notify_associations_changed();
            result
        })
        .await
        .map_err(|err| format!("File Types worker failed: {err}"))?;
    }

    #[cfg(not(windows))]
    {
        let _ = (app, to_register, to_unregister);
        Err("File associations are only supported natively on Windows.".into())
    }
}

#[tauri::command(async)]
pub async fn unregister_associations(
    app: tauri::AppHandle,
    extensions: Vec<String>,
) -> Result<(), String> {
    apply_associations(app, Vec::new(), extensions).await
}
