#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
#[cfg(windows)]
mod app;
#[cfg(all(windows, feature = "tauri-ui"))]
mod web_ui;
mod build_info;
#[cfg(any(windows, test))]
mod action_session;
#[cfg(any(windows, test))]
mod url_input;
#[cfg(any(windows, test))]
mod launcher_theme;
#[cfg(any(windows, test))]
mod result_layout;
#[cfg(any(windows, test))]
mod keyboard_menu;
#[cfg(windows)]
mod app_icons;
#[cfg(windows)]
mod context;
#[cfg(windows)]
mod result_menu_style;
#[cfg(windows)]
mod credentials;
#[cfg(any(windows, test))]
mod search;
#[cfg(any(windows, test))]
mod launcher_history;
#[cfg(any(windows, test))]
mod conversation;
#[cfg(any(windows, test))]
mod core;
#[cfg(any(windows, test))]
mod geometry;
#[cfg(any(windows, test))]
mod gesture;
#[cfg(any(windows, test))]
mod pick_click;
#[cfg(any(windows, test))]
mod selection_panel;
#[cfg(any(windows, test))]
mod host_input;
#[cfg(any(windows, test))]
mod host_candidates;
#[cfg(any(windows, test))]
mod anywhere_file_text;
#[cfg(any(windows, test))]
mod image_thumbnail;
#[cfg(any(windows, test))]
mod local_launch;
#[cfg(any(windows, test))]
mod local_reveal;
#[cfg(any(windows, test))]
mod host_clipboard;
#[cfg(windows)]
mod explorer_selection;
#[cfg(windows)]
mod hotkeys;
#[cfg(windows)]
mod mouse;
#[cfg(windows)]
mod native;
#[cfg(windows)]
mod network;
#[cfg(any(windows, test))]
mod plugin_import;
#[cfg(windows)]
mod plugin_preflight;
#[cfg(any(windows, test))]
mod plugins;
#[cfg(windows)]
mod settings_ui;
#[cfg(windows)]
mod plugin_frame;
#[cfg(windows)]
mod quick_output;
#[cfg(windows)]
mod quick_workbench;
#[cfg(any(windows, test))]
mod anywhere_question;
#[cfg(windows)]
mod anywhere_wic;
#[cfg(windows)]
mod offline_image;
#[cfg(any(windows, test))]
mod offline_translation;
#[cfg(any(windows, test))]
mod online_translation;
#[cfg(windows)]
mod anywhere_vision;
#[cfg(windows)]
mod anywhere_question_window;
#[cfg(windows)]
mod anywhere_attachment_modal;
#[cfg(windows)]
mod smoke;
#[cfg(windows)]
mod slow_clipboard_fixture;
#[cfg(windows)]
fn main() {
    if let Some(code) = plugin_preflight::run_cli() {
        std::process::exit(code);
    }
    if let Some(code) = build_info::run_cli() {
        std::process::exit(code);
    }
    if std::env::args().any(|a| a == "--smoke-test") {
        std::process::exit(if app::run(true, false) { 0 } else { 1 });
    }
    let tray = std::env::args().any(|a| a == "--tray");
    #[cfg(feature = "tauri-ui")]
    if !std::env::args().any(|a| a == "--native-ui") {
        std::process::exit(if web_ui::run(tray) { 0 } else { 1 });
    }
    let _ = app::run(false, tray);
}
#[cfg(not(windows))]
fn main() {
    if let Some(code) = build_info::run_cli() {
        std::process::exit(code);
    }
}
