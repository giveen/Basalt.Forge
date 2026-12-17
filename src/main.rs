#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod artifacts;
mod builtin_optimizer;
#[allow(dead_code)]
mod input;
mod install;
mod models;
mod open;
mod optimizer;
mod pages;
mod picker;
mod process;
mod settings;
mod state;
mod theme;
mod verify;
#[cfg(target_os = "linux")]
mod x11_position;

fn main() {
    app::run();
}
