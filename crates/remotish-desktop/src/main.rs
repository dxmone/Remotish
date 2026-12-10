//! Remotish skrivbordsapp med webbgränssnitt (Tauri 2 + WebView2). All logik ligger i Rust.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod admin;
mod commands;
mod controller;
// Miljöer och datahantering
mod editor;
mod envs;
mod last_env;
mod extapps;
mod logs;
mod multi;
mod offline;
mod portable;
mod prefs;
mod rights;
mod rocket_connect;
mod shared_env;
mod shortcut;
mod sync;
// Grafiska sessioner (VNC, RDP)
mod remote;
// Terminaltillägg, filöverföring och skript
mod script_rhai;
mod scripts;
mod sftp;
mod term_commands;
mod term_extras;
mod tftp;
mod tree_actions;
mod updater;
mod vault;
mod windows;
mod checkout;
mod sessions;
mod conn_extra;
mod zmodem;
// Terminalalternativ och X/Ymodem/Kermit
mod script_ext;
mod script_more;
mod term_options;
mod xfer;
// VT220/SCO/Wyse/TVI/TN3270-emuleringar
mod emulation;
mod answerback;
// Terminalfunktioner i gränssnittet: flikar, kloning, utskrift, XML, Default-session
mod crt_print;
mod crt_ui;
mod crt_xml;
// SSH-dialoger, värdnyckelhanterare, spårning och sessionsinformation
mod ssh_ui;

use commands::Shared;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::Manager;

fn main() {
    portable::prepare_process();
    tauri::Builder::default()
        .setup(|app| {
            let shared = Arc::new(Mutex::new(controller::Controller::new(app.handle().clone())));
            shared.lock().unwrap_or_else(|e| e.into_inner()).this = Arc::downgrade(&shared);
            // Pumptråd: hämtar sessionsdata och skickar den till webbvyn.
            let pump = shared.clone();
            std::thread::Builder::new().name("remotish-pump".into()).spawn(move || {
                loop {
                    pump.lock().unwrap_or_else(|e| e.into_inner()).pump();
                    std::thread::sleep(Duration::from_millis(8));
                }
            })?;
            app.manage(Shared(shared));
            script_more::apply_saved_caption(app.handle());
            updater::start(app.handle().clone());
            if background_window() {
                show_in_background(app);
            }
            Ok(())
        })
        // Sessionsfönster ("Anslut i separat fönster"): stängs fönstret stängs sessionen.
        .on_window_event(windows::on_window_event)
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            remote::ui_view_size,
            updater::update_state,
            updater::update_set_auto,
            updater::update_check,
            updater::update_download,
            updater::update_postpone,
            updater::update_install,
            rights::rights_global,
            commands::tree_get,
            commands::item_create_folder,
            commands::item_rename,
            commands::item_move,
            commands::item_delete,
            commands::item_add_favorite,
            commands::connect,
            commands::quick_connect,
            commands::connect_with_password,
            commands::cancel_password,
            commands::sessions_list,
            commands::term_attach,
            commands::term_input,
            commands::term_resize,
            commands::term_screen,
            commands::session_close,
            // Miljöer och datahantering
            envs::env_open_local,
            envs::env_open_default,
            envs::env_open_rocket_file,
            envs::env_open_sql,
            last_env::env_restore,
            last_env::env_last_sql,
            last_env::env_last_rocket_file,
            envs::env_sql_auth_types,
            envs::env_rocket_list,
            envs::import_defaults,
            envs::import_securecrt,
            envs::import_rdp,
            envs::pick_path,
            offline::env_offline_info,
            offline::env_open_sql_offline,
            offline::env_switch_offline,
            offline::env_reconnect,
            offline::offline_sync_get,
            offline::offline_sync_apply,
            offline::offline_sync_discard,
            portable::portable_info,
            portable::portable_create,
            multi::items_multi_edit_info,
            multi::items_multi_edit,
            multi::items_descendants,
            multi::items_delete,
            multi::items_move,
            multi::items_add_favorites,
            multi::items_connect,
            editor::item_get,
            tree_actions::item_copy_field,
            tree_actions::connect_with_options,
            tree_actions::connect_as_options,
            tree_actions::connect_as,
            tree_actions::connect_many_as,
            tree_actions::connect_with_protocol,
            tree_actions::connect_default_browser,
            tree_actions::open_external,
            tree_actions::connect_via_laps,
            tree_actions::items_disconnect,
            tree_actions::items_reconnect,
            tree_actions::connection_copy_password,
            tree_actions::items_ping,
            tree_actions::item_history,
            tree_actions::items_create_shortcut,
            tree_actions::startup_connect,
            tree_actions::folder_set_sort,
            tree_actions::folder_sort_get,
            tree_actions::item_move_step,
            tree_actions::undo_info,
            tree_actions::undo_last,
            tree_actions::items_admin,
            tree_actions::items_wake_on_lan,
            tree_actions::settings_wake_on_lan,
            tree_actions::settings_set_wake_on_lan,
            windows::session_windows,
            checkout::item_states_refresh,
            checkout::item_state_refresh_interval,
            checkout::item_checkout_info,
            checkout::item_check_toggle,
            checkout::item_state_reset,
            checkout::item_state_accept,
            sessions::server_sessions,
            sessions::session_refresh_interval,
            sessions::server_session_logoff,
            sessions::server_session_message,
            sessions::server_session_shadow,
            sessions::server_session_info,
            conn_extra::connect_multiple_options,
            conn_extra::multi_options_profiles,
            conn_extra::multi_options_profile_delete,
            conn_extra::ext_app_menu,
            conn_extra::connect_ext_app,
            conn_extra::copy_menu_settings,
            sync::sync_now,
            sync::sync_source_get,
            sync::rocket_sync_get,
            sync::rocket_sync_set,
            sync::rocket_sync_folder_create,
            sync::item_roles_get,
            sync::item_role_add,
            sync::item_role_remove,
            editor::item_usage_preview,
            editor::item_save,
            editor::item_new_options,
            editor::item_make_public,
            editor::credential_reveal_password,
            editor::credential_copy_password,
            logs::logs_info,
            logs::logs_get,
            editor::editor_options,
            editor::keymap_import,
            editor::key_file_import,
            editor::item_move_to,
            editor::item_info_get,
            editor::variables_get,
            editor::variables_set,
            extapps::app_run,
            sync::sync_ad,
            sync::sync_keepass,
            prefs::settings_info,
            prefs::settings_set_download_dir,
            prefs::reveal_path,
            // Grafiska sessioner (VNC, RDP)
            remote::remote_attach,
            remote::remote_detach,
            remote::remote_refresh,
            remote::remote_ack,
            remote::remote_input,
            remote::remote_get_info,
            remote::remote_focus,
            remote::remote_resize,
            remote::remote_stats,
            remote::remote_fb_info,
            remote::remote_reconnect,
            remote::remote_record,
            remote::remote_screenshot,
            remote::remote_settings_get,
            remote::remote_settings_set,
            remote::window_fullscreen,
            // Terminaltillägg, filöverföring och skript
            term_commands::term_start,
            term_commands::term_info,
            term_commands::term_reconnect,
            term_commands::term_disconnect,
            term_commands::term_focus,
            term_commands::term_send,
            term_commands::term_log_start,
            term_commands::term_log_stop,
            term_commands::term_log_default,
            term_commands::term_set_keymap,
            term_commands::buttons_get,
            term_commands::buttons_save,
            term_commands::buttons_press,
            term_commands::zmodem_state,
            term_commands::zmodem_send_files,
            term_commands::zmodem_cancel,
            term_commands::sftp_view,
            term_commands::sftp_navigate,
            term_commands::ftp_connect,
            term_commands::local_list,
            term_commands::local_mkdir,
            term_commands::sftp_up,
            term_commands::sftp_mkdir,
            term_commands::sftp_rename,
            term_commands::sftp_delete,
            term_commands::sftp_upload,
            term_commands::sftp_upload_data,
            term_commands::sftp_download,
            term_commands::tftp_view,
            term_commands::tftp_start,
            term_commands::tftp_stop,
            term_commands::tftp_clear_log,
            term_commands::scripts_view,
            term_commands::script_run_file,
            term_commands::script_run_source,
            term_commands::script_stop,
            term_commands::script_dialog_reply,
            term_commands::script_clear_log,
            // Terminalalternativ och filöverföring (term_options.rs, xfer.rs)
            term_options::term_prefs_get,
            term_options::term_prefs_set,
            term_options::term_lock,
            term_options::term_unlock,
            term_options::term_paste,
            term_options::term_clipboard_set,
            term_options::term_clipboard_get,
            term_options::script_record_start,
            term_options::script_record_stop,
            xfer::xfer_send,
            xfer::xfer_receive,
            xfer::xfer_state,
            xfer::xfer_cancel,
            // Emuleringar och loggklockan (emulation.rs, term_options.rs)
            emulation::term_key,
            term_options::term_test_clock,
            // Terminalfunktioner i gränssnittet (crt_ui.rs)
            crt_ui::dialog_test_answers,
            crt_ui::term_clone,
            crt_ui::command_window_get,
            crt_ui::command_window_set,
            crt_ui::term_paste_quoted,
            crt_ui::default_session_get,
            crt_ui::default_session_set,
            crt_ui::default_session_from_item,
            crt_ui::securecrt_xml_export,
            crt_ui::securecrt_xml_import,
            crt_ui::print_info,
            crt_ui::term_print,
            // SSH-dialoger och sessionsinformation (ssh_ui.rs)
            ssh_ui::ssh_prompts,
            ssh_ui::ssh_prompt_reply,
            ssh_ui::host_keys_list,
            ssh_ui::host_key_delete,
            ssh_ui::host_keys_import,
            ssh_ui::host_key_export,
            ssh_ui::host_keys_export,
            ssh_ui::ssh_host_ca_get,
            ssh_ui::ssh_host_ca_set,
            ssh_ui::term_trace_get,
            ssh_ui::term_trace_set,
            ssh_ui::term_conn_info,
        ])
        .run(context())
        .expect("Remotish kunde inte starta");
}

/// Helhetstesterna sätter `REMOTISH_BACKGROUND_WINDOW=1`: fönstret får då inte störa den som
/// arbetar vid datorn (se [`show_in_background`]).
pub fn background_window() -> bool {
    std::env::var_os("REMOTISH_BACKGROUND_WINDOW").is_some_and(|v| v == "1")
}

/// Tauri-konfigurationen. I bakgrundsläget skapas huvudfönstret dolt, utan fokus och utan knapp i
/// aktivitetsfältet; [`show_in_background`] visar det sedan utanför skärmen.
fn context() -> tauri::Context<tauri::Wry> {
    let mut context = tauri::generate_context!();
    if background_window() {
        for w in &mut context.config_mut().app.windows {
            w.visible = false;
            w.focus = false;
            w.center = false;
            w.skip_taskbar = true;
        }
    }
    context
}

/// Visar huvudfönstret långt utanför skärmen, längst bak i z-ordningen och utan att aktivera det.
/// Fönstret är fortfarande "synligt" för WebView2, så sidan renderas och kan styras via CDP.
fn show_in_background(app: &tauri::App) {
    let Some(win) = app.get_webview_window("main") else { return };
    show_window_in_background(&win);
}

/// Visar ett fönster (huvudfönstret eller ett sessionsfönster) långt utanför skärmen, längst bak i
/// z-ordningen och utan att aktivera det.
pub fn show_window_in_background(win: &tauri::WebviewWindow) {
    #[cfg(windows)]
    if let Ok(hwnd) = win.hwnd() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowPos, HWND_BOTTOM, SWP_NOACTIVATE, SWP_NOSIZE, SWP_SHOWWINDOW};
        // SAFETY: hwnd är huvudfönstrets giltiga handtag; anropet ändrar bara position och synlighet.
        unsafe {
            SetWindowPos(hwnd.0 as _, HWND_BOTTOM, -30000, -30000, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        return;
    }
    let _ = win.set_position(tauri::PhysicalPosition::new(-30000, -30000));
    let _ = win.show();
}
