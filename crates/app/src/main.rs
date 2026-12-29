//! Wi-Fi Switcheroo: joins the right Wi-Fi network for the app you are using.
//!
//! One program with two modes. Without arguments it runs in the tray. With
//! `--settings` it shows the settings window and exits when that is closed.

// Debug builds keep a console for log messages.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod proxy;
mod settings;
mod theme;

use switcheroo_core::Config;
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
    // For trying out rules: `--proxy [settings file]` runs next to the tray program.
    let mut args = std::env::args_os().skip_while(|arg| arg != "--proxy");
    if args.next().is_some() {
        let file = args.next().map_or_else(system::config_file, Into::into);
        if let Err(error) = Config::load(&file).and_then(proxy::run_alone) {
            eprintln!("could not run the proxy: {error}");
            std::process::exit(1);
        }
        return;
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
