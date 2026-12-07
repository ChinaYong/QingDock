#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
#[cfg(windows)]
mod app;
#[cfg(any(windows, test))]
mod core;
#[cfg(any(windows, test))]
mod gesture;
#[cfg(windows)]
mod mouse;
#[cfg(windows)]
mod native;
#[cfg(windows)]
mod network;
#[cfg(any(windows, test))]
mod plugins;
#[cfg(windows)]
fn main() {
    if std::env::args().any(|a| a == "--smoke-test") {
        std::process::exit(if app::run(true) { 0 } else { 1 });
    }
    let _ = app::run(false);
}
#[cfg(not(windows))]
fn main() {}
