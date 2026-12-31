//! Open, recently used, and installed `.app` bundles on macOS.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::{env, fs};

use objc2_app_kit::{NSApplicationActivationPolicy, NSWorkspace};

use super::system::app_bundle_or_exe;

const MAX_FREQUENT: usize = 20;

/// An app entry shown in the picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    pub name: String,
    pub path: PathBuf,
}

/// Discovered apps grouped into open windows, frequent/recent apps, and other installed apps.
#[derive(Debug, Clone, Default)]
pub struct DiscoveredApps {
    pub open: Vec<AppEntry>,
    pub frequent: Vec<AppEntry>,
    pub installed: Vec<AppEntry>,
}

/// Running GUI apps currently open on macOS, sorted by name.
pub fn open_apps() -> Vec<(String, PathBuf)> {
    let own = env::current_exe().ok().map(|exe| path_key(&app_bundle_or_exe(&exe)));
    let workspace = NSWorkspace::sharedWorkspace();
    let running = workspace.runningApplications();
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for app in running.iter() {
        if app.activationPolicy() != NSApplicationActivationPolicy::Regular {
            continue;
        }
        let Some(url) = app.bundleURL().or_else(|| app.executableURL()) else {
            continue;
        };
        let Some(path_str) = url.path() else {
            continue;
        };
        let path = PathBuf::from(path_str.to_string());
        let key = path_key(&path);
        if own.as_deref() == Some(key.as_str()) || !seen.insert(key) {
            continue;
        }
        let name = app
            .localizedName()
            .map(|n| n.to_string())
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| app_name(&path));
        apps.push((name, path));
    }
    apps.sort_by_key(|(name, _)| name.to_lowercase());
    apps
}

/// Discovers open apps, recently used apps from agent history, and installed `.app` bundles.
pub fn discover_apps(agent_recents: &[PathBuf]) -> DiscoveredApps {
    let own = env::current_exe().ok().map(|exe| path_key(&app_bundle_or_exe(&exe)));
    let mut seen = HashSet::new();
    if let Some(own_key) = own {
        seen.insert(own_key);
    }

    let mut open = Vec::new();
    for (name, path) in open_apps() {
        if seen.insert(path_key(&path)) {
            open.push(AppEntry { name, path });
        }
    }

    let mut frequent = Vec::new();
    for path in agent_recents {
        if frequent.len() >= MAX_FREQUENT {
            break;
        }
        if is_useful_app_path(path) && path.exists() && seen.insert(path_key(path)) {
            frequent.push(AppEntry { name: app_name(path), path: path.clone() });
        }
    }

    let mut installed = Vec::new();
    let mut search_dirs = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/Applications/Utilities"),
        PathBuf::from("/System/Applications"),
        PathBuf::from("/System/Applications/Utilities"),
    ];
    if let Some(home) = env::var_os("HOME") {
        search_dirs.push(PathBuf::from(home).join("Applications"));
    }
    for dir in search_dirs {
        let Ok(entries) = fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if is_useful_app_path(&path) && seen.insert(path_key(&path)) {
                installed.push(AppEntry { name: app_name(&path), path });
            }
        }
    }
    installed.sort_by_key(|entry| entry.name.to_lowercase());
    DiscoveredApps { open, frequent, installed }
}

/// Human-friendly app name (`Google Chrome` for `/Applications/Google Chrome.app`).
pub fn app_name(path: &Path) -> String {
    if let Some(file) = path.file_name().map(|f| f.to_string_lossy())
        && let Some(stripped) = file.strip_suffix(".app").or_else(|| file.strip_suffix(".APP"))
    {
        return stripped.to_owned();
    }
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

fn is_useful_app_path(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("app"))
}
