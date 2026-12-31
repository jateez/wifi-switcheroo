//! Settings folder, LaunchAgent autostart, macOS proxy switching, and System Settings links.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs, io};

const LAUNCH_AGENT_LABEL: &str = "com.wifiswitcheroo.agent";
const MANAGED_PROXY_FILE: &str = "managed-hotspot-proxy.json";
const PROXY_ENV_FILE: &str = "proxy.env";

pub fn config_file() -> PathBuf {
    data_dir().join("config.toml")
}

pub fn recent_apps_file() -> PathBuf {
    data_dir().join("recent_apps.toml")
}

pub fn audit_log_file() -> PathBuf {
    data_dir().join("proxy-audit.jsonl")
}

pub fn data_folder() -> PathBuf {
    data_dir()
}

pub fn transparent_routing_active() -> bool {
    false
}

/// One secondary Wi-Fi network's L3 IPv4 routes and Split-DNS domains (Windows-only).
#[allow(dead_code)]
pub struct TransparentRouteSpec<'a> {
    pub network: &'a str,
    pub prefixes: &'a [String],
    pub namespaces: &'a [String],
    pub exact_hosts: &'a [String],
}

pub fn apply_transparent_routing(_plans: &[TransparentRouteSpec<'_>]) -> io::Result<()> {
    Err(io::Error::other(
        "Transparent L3 routing is Windows-only. Use the Routing Proxy or Hotspot Client on macOS.",
    ))
}

pub fn rollback_transparent_routing() -> io::Result<()> {
    Ok(())
}

pub fn open_path(path: &Path) {
    let _ = Command::new("open").arg(path).spawn();
}

fn home_dir() -> PathBuf {
    env::var_os("HOME").map(PathBuf::from).unwrap_or_else(env::temp_dir)
}

fn data_dir() -> PathBuf {
    home_dir().join("Library").join("Application Support").join("wifi-switcheroo")
}

pub fn installed_exe() -> PathBuf {
    PathBuf::from("/Applications/Wi-Fi Switcheroo.app/Contents/MacOS/wifi-switcheroo")
}

fn launch_agent_plist() -> PathBuf {
    home_dir().join("Library").join("LaunchAgents").join(format!("{LAUNCH_AGENT_LABEL}.plist"))
}

pub fn starts_with_system() -> bool {
    let plist = launch_agent_plist();
    let Ok(contents) = fs::read_to_string(&plist) else {
        return false;
    };
    let Ok(exe) = env::current_exe() else {
        return true;
    };
    contents.contains(&xml_escape(&exe.to_string_lossy()))
}

pub fn set_starts_with_system(enabled: bool) -> io::Result<()> {
    let plist = launch_agent_plist();
    if enabled {
        let exe = env::current_exe()?;
        if let Some(parent) = plist.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LAUNCH_AGENT_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>ProcessType</key>
  <string>Interactive</string>
</dict>
</plist>
"#,
            exe = xml_escape(&exe.to_string_lossy())
        );
        fs::write(&plist, body)?;
    } else if plist.exists() {
        let _ = Command::new("launchctl").args(["unload", &plist.to_string_lossy()]).output();
        fs::remove_file(&plist)?;
    }
    Ok(())
}

pub fn install() -> io::Result<PathBuf> {
    set_starts_with_system(true)?;
    env::current_exe()
}

pub fn uninstall() -> io::Result<()> {
    let _ = clear_hotspot_proxy(true);
    set_starts_with_system(false)
}

pub fn open_location_settings() {
    open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_LocationServices");
}

pub fn open_proxy_settings() {
    open_url("x-apple.systempreferences:com.apple.Network-Settings.extension");
}

pub fn open_hotspot_settings() {
    open_url("x-apple.systempreferences:com.apple.Sharing-Settings.extension");
}

fn open_url(url: &str) {
    let _ = Command::new("open").arg(url).spawn();
}

/// Whether the macOS Application Firewall allows inbound connections for this app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirewallState {
    Allowed,
    Missing,
    Unknown,
}

const SOCKETFILTERFW: &str = "/usr/libexec/ApplicationFirewall/socketfilterfw";

pub fn firewall_state() -> FirewallState {
    let Ok(global) = Command::new(SOCKETFILTERFW).arg("--getglobalstate").output() else {
        return FirewallState::Unknown;
    };
    let text = String::from_utf8_lossy(&global.stdout).to_ascii_lowercase();
    if text.contains("disabled") || text.contains("state = 0") {
        return FirewallState::Allowed;
    }
    let Ok(exe) = env::current_exe() else {
        return FirewallState::Unknown;
    };
    let Ok(list) = Command::new(SOCKETFILTERFW).arg("--listapps").output() else {
        return FirewallState::Unknown;
    };
    let apps_text = String::from_utf8_lossy(&list.stdout);
    let target = app_bundle_or_exe(&exe).to_string_lossy().to_ascii_lowercase();
    let mut matched = false;
    for line in apps_text.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains(&target) {
            matched = true;
            if lower.contains("allow") {
                return FirewallState::Allowed;
            }
        } else if matched {
            if lower.contains("allow incoming") {
                return FirewallState::Allowed;
            }
            if lower.contains("block incoming") {
                return FirewallState::Missing;
            }
            matched = false;
        }
    }
    FirewallState::Missing
}

pub fn allow_in_firewall(_remote_cidrs: &[String]) -> io::Result<()> {
    let exe = env::current_exe()?;
    let target = app_bundle_or_exe(&exe);
    let quoted = shell_quote(&target.to_string_lossy());
    let script = format!(
        "do shell script \"{SOCKETFILTERFW} --add {quoted} && {SOCKETFILTERFW} --unblockapp {quoted}\" with administrator privileges"
    );
    let status = Command::new("osascript").args(["-e", &script]).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("macOS Firewall elevation was cancelled or failed"))
    }
}

pub fn remove_from_firewall() -> io::Result<()> {
    let exe = env::current_exe()?;
    let target = app_bundle_or_exe(&exe);
    let quoted = shell_quote(&target.to_string_lossy());
    let script = format!(
        "do shell script \"{SOCKETFILTERFW} --remove {quoted}\" with administrator privileges"
    );
    let status = Command::new("osascript").args(["-e", &script]).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("macOS Firewall elevation was cancelled or failed"))
    }
}

/// Returns the enclosing `.app` bundle path when running inside one, or the executable path.
pub(super) fn app_bundle_or_exe(exe: &Path) -> PathBuf {
    for ancestor in exe.ancestors() {
        if ancestor.extension().is_some_and(|e| e.eq_ignore_ascii_case("app")) {
            return ancestor.to_path_buf();
        }
    }
    exe.to_path_buf()
}

/// Applies macOS Wi-Fi proxy settings (and optional CLI env vars) while connected to
/// a paired hotspot SSID.
pub fn apply_hotspot_proxy(proxy: &str, use_pac: bool, cli_env: bool) -> io::Result<()> {
    let service = wifi_network_service()?;
    let (host, port) = split_host_port(proxy);

    if use_pac {
        let _ = run_networksetup(&["-setwebproxystate", &service, "off"]);
        let _ = run_networksetup(&["-setsecurewebproxystate", &service, "off"]);
        let _ = run_networksetup(&["-setsocksfirewallproxystate", &service, "off"]);
        run_networksetup(&["-setautoproxyurl", &service, &format!("http://{proxy}/proxy.pac")])?;
        run_networksetup(&["-setautoproxystate", &service, "on"])?;
    } else {
        let _ = run_networksetup(&["-setautoproxystate", &service, "off"]);
        run_networksetup(&["-setwebproxy", &service, &host, &port])?;
        run_networksetup(&["-setsecurewebproxy", &service, &host, &port])?;
        run_networksetup(&["-setsocksfirewallproxy", &service, &host, &port])?;
        let _ = run_networksetup(&[
            "-setproxybypassdomains",
            &service,
            "localhost",
            "127.0.0.1",
            "::1",
            &host,
            "*.local",
        ]);
        run_networksetup(&["-setwebproxystate", &service, "on"])?;
        run_networksetup(&["-setsecurewebproxystate", &service, "on"])?;
        run_networksetup(&["-setsocksfirewallproxystate", &service, "on"])?;
    }

    if cli_env {
        let url = format!("http://{proxy}");
        let no_proxy = format!("localhost,127.0.0.1,::1,{host}");
        for (k, v) in [
            ("HTTP_PROXY", url.as_str()),
            ("HTTPS_PROXY", url.as_str()),
            ("http_proxy", url.as_str()),
            ("https_proxy", url.as_str()),
            ("NO_PROXY", no_proxy.as_str()),
            ("no_proxy", no_proxy.as_str()),
        ] {
            let _ = Command::new("launchctl").args(["setenv", k, v]).output();
        }
        let dir = data_dir();
        let _ = fs::create_dir_all(&dir);
        let snippet = format!(
            "export HTTP_PROXY=\"{url}\"\nexport HTTPS_PROXY=\"{url}\"\n\
             export http_proxy=\"{url}\"\nexport https_proxy=\"{url}\"\n\
             export NO_PROXY=\"{no_proxy}\"\nexport no_proxy=\"{no_proxy}\"\n"
        );
        let _ = fs::write(dir.join(PROXY_ENV_FILE), snippet);
    }

    let dir = data_dir();
    let _ = fs::create_dir_all(&dir);
    let _ = fs::write(
        dir.join(MANAGED_PROXY_FILE),
        format!("{{\"service\":\"{}\",\"cli_env\":{cli_env}}}\n", service.replace('"', "")),
    );
    Ok(())
}

/// Returns `Some(had_cli_env)` if a previous session left a Switcheroo-managed hotspot proxy
/// behind (e.g. after a crash or reboot) so startup can self-heal back to Direct.
pub fn stale_hotspot_proxy() -> Option<bool> {
    let text = fs::read_to_string(data_dir().join(MANAGED_PROXY_FILE)).ok()?;
    Some(text.contains("\"cli_env\":true"))
}

/// Restores macOS Wi-Fi proxy to Direct and optionally clears managed CLI env vars.
pub fn clear_hotspot_proxy(clear_cli_env: bool) -> io::Result<()> {
    let service = wifi_network_service().unwrap_or_else(|_| "Wi-Fi".to_owned());
    let _ = run_networksetup(&["-setwebproxystate", &service, "off"]);
    let _ = run_networksetup(&["-setsecurewebproxystate", &service, "off"]);
    let _ = run_networksetup(&["-setsocksfirewallproxystate", &service, "off"]);
    let _ = run_networksetup(&["-setautoproxystate", &service, "off"]);

    if clear_cli_env {
        for k in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy", "NO_PROXY", "no_proxy"]
        {
            let _ = Command::new("launchctl").args(["unsetenv", k]).output();
        }
        let _ = fs::remove_file(data_dir().join(PROXY_ENV_FILE));
    }
    let _ = fs::remove_file(data_dir().join(MANAGED_PROXY_FILE));
    Ok(())
}

fn wifi_network_service() -> io::Result<String> {
    let output = Command::new("networksetup").arg("-listallnetworkservices").output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let services: Vec<&str> = text
        .lines()
        .skip(1)
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('*'))
        .collect();
    if let Some(exact) = services.iter().find(|s| s.eq_ignore_ascii_case("Wi-Fi")) {
        return Ok((*exact).to_owned());
    }
    if let Some(wifi) = services.iter().find(|s| {
        let lower = s.to_ascii_lowercase();
        lower.contains("wi-fi") || lower.contains("airport") || lower.contains("wlan")
    }) {
        return Ok((*wifi).to_owned());
    }
    Ok("Wi-Fi".to_owned())
}

fn run_networksetup(args: &[&str]) -> io::Result<()> {
    let output = Command::new("networksetup").args(args).output()?;
    if output.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&output.stderr);
        let msg = err.trim();
        Err(io::Error::other(if msg.is_empty() {
            format!("networksetup {} failed", args.first().copied().unwrap_or_default())
        } else {
            msg.to_owned()
        }))
    }
}

fn split_host_port(proxy: &str) -> (String, String) {
    if let Some((host, port)) = proxy.rsplit_once(':') {
        let host = host.trim().trim_matches(['[', ']']);
        let port = port.trim();
        if !host.is_empty() && !port.is_empty() {
            return (host.to_owned(), port.to_owned());
        }
    }
    (proxy.trim().to_owned(), "8899".to_owned())
}

fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn shell_quote(input: &str) -> String {
    format!("'{}'", input.replace('\'', "'\\''"))
}
