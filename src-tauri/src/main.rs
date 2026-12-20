#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]
#[cfg(windows)]
fn main() {
    canvas_instant_lib::run()
}
#[cfg(not(windows))]
fn main() {
    eprintln!("Use Windows or cargo tauri android dev to run Canvas Instant.")
}
