#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod artifacts;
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

fn main() {
    app::run();
}
