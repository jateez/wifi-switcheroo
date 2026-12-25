//! Wi-Fi Switcheroo: joins the right Wi-Fi network for the app you are using.
//!
//! One program with two modes. Without arguments it runs in the tray. With
//! `--settings` it shows the settings window and exits when that is closed.

// Debug builds keep a console for log messages.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod settings;
mod theme;

use switcheroo_platform::{shell, system};

fn main() {
    if std::env::args().any(|arg| arg == "--install") {
        if let Err(error) = system::install() {
            eprintln!("could not install: {error}");
            std::process::exit(1);
        }
        return;
    }
    if std::env::args().any(|arg| arg == "--uninstall") {
        if let Err(error) = system::uninstall() {
            eprintln!("could not uninstall: {error}");
            std::process::exit(1);
        }
        return;
    }
    if std::env::args().any(|arg| arg == "--settings") {
        return settings::run();
    }
    if !shell::claim_single_instance() {
        // Starting the app again is how people look for its window.
        shell::ask_to_open_settings();
        return;
    }
    if let Err(error) = agent::run() {
        eprintln!("could not start: {error}");
        std::process::exit(1);
    }
}
