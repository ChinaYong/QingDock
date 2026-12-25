#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
#[cfg(any(windows, test))]
mod action_session;
#[cfg(windows)]
mod anywhere_attachment_modal;
#[cfg(any(windows, test))]
mod anywhere_file_text;
#[cfg(any(windows, test))]
mod anywhere_question;
#[cfg(windows)]
mod anywhere_question_window;
#[cfg(windows)]
mod anywhere_vision;
#[cfg(windows)]
mod anywhere_wic;
#[cfg(windows)]
mod app;
#[cfg(windows)]
mod app_icons;
mod build_info;
#[cfg(windows)]
mod context;
#[cfg(any(windows, test))]
mod conversation;
#[cfg(any(windows, test))]
mod core;
#[cfg(windows)]
mod credentials;
#[cfg(windows)]
mod explorer_selection;
#[cfg(any(windows, test))]
mod geometry;
#[cfg(any(windows, test))]
mod gesture;
#[cfg(any(windows, test))]
mod host;
#[cfg(any(windows, test))]
mod host_candidates;
#[cfg(any(windows, test))]
mod host_clipboard;
#[cfg(any(windows, test))]
mod host_input;
#[cfg(windows)]
mod hotkeys;
#[cfg(any(windows, test))]
mod image_thumbnail;
#[cfg(any(windows, test))]
mod keyboard_menu;
#[cfg(any(windows, test))]
mod launcher_history;
#[cfg(any(windows, test))]
mod launcher_theme;
#[cfg(any(windows, test))]
mod local_launch;
#[cfg(any(windows, test))]
mod local_reveal;
#[cfg(windows)]
mod mouse;
#[cfg(windows)]
mod native;
#[cfg(windows)]
mod network;
#[cfg(windows)]
mod offline_image;
#[cfg(any(windows, test))]
mod offline_translation;
#[cfg(any(windows, test))]
mod online_translation;
#[cfg(any(windows, test))]
mod pages;
#[cfg(any(windows, test))]
mod pick_click;
#[cfg(windows)]
mod platform;
#[cfg(windows)]
mod plugin_frame;
#[cfg(any(windows, test))]
mod plugin_import;
#[cfg(windows)]
mod plugin_preflight;
#[cfg(any(windows, test))]
mod plugins;
#[cfg(windows)]
mod quick_output;
#[cfg(windows)]
mod quick_workbench;
#[cfg(windows)]
mod rendering;
#[cfg(any(windows, test))]
mod result_layout;
#[cfg(windows)]
mod result_menu_style;
#[cfg(any(windows, test))]
mod search;
#[cfg(any(windows, test))]
mod selection_panel;
#[cfg(windows)]
mod settings_ui;
#[cfg(windows)]
mod slow_clipboard_fixture;
#[cfg(windows)]
mod smoke;
#[cfg(windows)]
mod ui_d2d;
#[cfg(windows)]
mod ui_home;
#[cfg(windows)]
mod ui_icons;
#[cfg(windows)]
mod ui_pick;
#[cfg(any(windows, test))]
mod ui_tokens;
#[cfg(any(windows, test))]
mod url_input;
#[cfg(windows)]
fn main() {
    if let Some(code) = plugin_preflight::run_cli() {
        std::process::exit(code);
    }
    if let Some(code) = build_info::run_cli() {
        std::process::exit(code);
    }
    let smoke_test = std::env::args().any(|a| a == "--smoke-test");
    let smoke_desktop = std::env::args().any(|a| a == "--smoke-desktop");
    if std::env::args().any(|a| a == "--smoke-manual") {
        println!("smoke tier manual: status=required cases=P1,P2,P3,P4,P5,O1");
        println!("see docs/workflow-acceptance.md for the manual acceptance steps");
        std::process::exit(0);
    }
    if smoke_test || smoke_desktop {
        std::process::exit(if app::run(true, false, smoke_desktop) {
            0
        } else {
            1
        });
    }
    let tray = std::env::args().any(|a| a == "--tray");
    let _ = app::run(false, tray, false);
}
#[cfg(not(windows))]
fn main() {
    if let Some(code) = build_info::run_cli() {
        std::process::exit(code);
    }
}
