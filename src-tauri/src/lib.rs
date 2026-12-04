mod commands;

#[cfg(feature = "steam-addon")]
use commands::steam_addon::{catalog, copy, drives, metadata, steam, vdf_isolation};
use commands::{vault_catalog, vault_transfer};
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Manager, WindowEvent,
};

const TRAY_ID: &str = "main-tray";

#[tauri::command]
fn quit_app(app_handle: tauri::AppHandle) {
    app_handle.exit(0);
}

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

#[tauri::command]
fn available_integrations() -> Vec<&'static str> {
    #[cfg(feature = "steam-addon")]
    return vec!["steam"];
    #[cfg(not(feature = "steam-addon"))]
    Vec::new()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_store::Builder::default().build())
        .manage(vault_transfer::ActiveTransfer::default());
    #[cfg(feature = "steam-addon")]
    let builder = builder.manage(copy::CopyControlState::default());

    builder
        .invoke_handler(tauri::generate_handler![
            #[cfg(feature = "steam-addon")]
            drives::scan_vault_ssd,
            #[cfg(feature = "steam-addon")]
            drives::scan_local_steam_libraries,
            #[cfg(feature = "steam-addon")]
            drives::discover_vault_letters,
            #[cfg(feature = "steam-addon")]
            drives::scan_local_only_games,
            #[cfg(feature = "steam-addon")]
            catalog::get_ssd_catalog,
            #[cfg(feature = "steam-addon")]
            catalog::upsert_game,
            #[cfg(feature = "steam-addon")]
            catalog::rescan_ssd,
            #[cfg(feature = "steam-addon")]
            copy::copy_game,
            #[cfg(feature = "steam-addon")]
            copy::push_to_vault,
            #[cfg(feature = "steam-addon")]
            copy::copy_to_vault,
            #[cfg(feature = "steam-addon")]
            copy::delete_from_vault,
            #[cfg(feature = "steam-addon")]
            copy::hide_vault_manifest,
            #[cfg(feature = "steam-addon")]
            copy::restore_vault_manifest,
            #[cfg(feature = "steam-addon")]
            copy::discard_hidden_vault_manifest,
            #[cfg(feature = "steam-addon")]
            vdf_isolation::isolate_vault_for_steam_update,
            #[cfg(feature = "steam-addon")]
            vdf_isolation::restore_vault_from_isolation,
            #[cfg(feature = "steam-addon")]
            copy::remove_local_game,
            #[cfg(feature = "steam-addon")]
            copy::pause_copy,
            #[cfg(feature = "steam-addon")]
            copy::resume_copy,
            #[cfg(feature = "steam-addon")]
            copy::cancel_copy,
            #[cfg(feature = "steam-addon")]
            steam::parse_library_folders_vdf,
            #[cfg(feature = "steam-addon")]
            steam::register_game_in_steam,
            #[cfg(feature = "steam-addon")]
            steam::launch_game,
            #[cfg(feature = "steam-addon")]
            steam::check_installed_games,
            #[cfg(feature = "steam-addon")]
            metadata::fetch_steam_metadata,
            #[cfg(feature = "steam-addon")]
            metadata::resolve_app_id,
            #[cfg(feature = "steam-addon")]
            metadata::check_vault_updates,
            #[cfg(feature = "steam-addon")]
            metadata::read_local_appmanifest_state,
            available_integrations,
            vault_catalog::open_vault,
            vault_catalog::name_snapshot,
            vault_catalog::list_named_snapshots,
            vault_catalog::inspect_revision,
            vault_catalog::compare_revisions,
            vault_catalog::inspect_working_copy,
            vault_catalog::manage_vault,
            vault_transfer::run_vault_transfer,
            vault_transfer::cancel_vault_transfer,
            quit_app,
        ])
        .setup(|app| {
            let show_item =
                MenuItem::with_id(app, "show", "Show Universal Vault", true, None::<&str>)?;
            let separator = PredefinedMenuItem::separator(app)?;
            let exit_item =
                MenuItem::with_id(app, "exit", "Exit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_item, &separator, &exit_item])?;

            let icon = app
                .default_window_icon()
                .cloned()
                .ok_or("default window icon missing")?;

            TrayIconBuilder::with_id(TRAY_ID)
                .icon(icon)
                .tooltip("Universal Vault")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => show_main_window(app),
                    "exit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                })
                .build(app)?;

            Ok(())
        })
        .on_window_event(|window, event| match event {
            // Hide to tray instead of exiting when the user clicks X.
            // Long-running copies continue running; tray tooltip reflects
            // their progress. Explicit exit comes from the tray menu or
            // the in-app Exit button.
            WindowEvent::CloseRequested { api, .. } => {
                let _ = window.hide();
                api.prevent_close();
            }
            // Minimize-to-tray: when Windows minimizes the window, hide it
            // entirely so the icon disappears from the taskbar and lives
            // only in the system tray.
            WindowEvent::Resized(_) => {
                if window.is_minimized().unwrap_or(false) {
                    let _ = window.hide();
                }
            }
            _ => {}
        })
        .run(tauri::generate_context!())
        .expect("error while running Universal Vault");
}
