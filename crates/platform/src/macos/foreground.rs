//! Which app (and active browser URL, when applicable) is in front on macOS.

use std::path::{Path, PathBuf};
use std::process::Command;

use objc2_app_kit::NSWorkspace;

/// Path of the `.app` bundle (or executable) currently in front.
pub fn current_app() -> Option<PathBuf> {
    let workspace = NSWorkspace::sharedWorkspace();
    let front = workspace.frontmostApplication()?;
    let url = front.bundleURL().or_else(|| front.executableURL())?;
    let path = url.path()?;
    Some(PathBuf::from(path.to_string()))
}

/// Foreground app path and, if it is a supported browser, the active tab URL.
pub fn current_app_and_url() -> (Option<PathBuf>, Option<String>) {
    let app = current_app();
    let url = app.as_deref().and_then(browser_url);
    (app, url)
}

fn browser_url(app: &Path) -> Option<String> {
    let name = app.file_name()?.to_string_lossy().to_ascii_lowercase();
    let script = match name.as_str() {
        "google chrome.app" => {
            r#"tell application "Google Chrome" to if (count of windows) > 0 then get URL of active tab of front window"#
        }
        "safari.app" => {
            r#"tell application "Safari" to if (count of windows) > 0 then get URL of current tab of front window"#
        }
        "arc.app" => {
            r#"tell application "Arc" to if (count of windows) > 0 then get URL of active tab of front window"#
        }
        "brave browser.app" => {
            r#"tell application "Brave Browser" to if (count of windows) > 0 then get URL of active tab of front window"#
        }
        "microsoft edge.app" => {
            r#"tell application "Microsoft Edge" to if (count of windows) > 0 then get URL of active tab of front window"#
        }
        "vivaldi.app" => {
            r#"tell application "Vivaldi" to if (count of windows) > 0 then get URL of active tab of front window"#
        }
        "opera.app" => {
            r#"tell application "Opera" to if (count of windows) > 0 then get URL of active tab of front window"#
        }
        "chromium.app" => {
            r#"tell application "Chromium" to if (count of windows) > 0 then get URL of active tab of front window"#
        }
        _ => return None,
    };
    let output = Command::new("osascript").args(["-e", script]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let url = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!url.is_empty()).then_some(url)
}
