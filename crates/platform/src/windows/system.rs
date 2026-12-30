//! Settings folder, start with Windows, Start Menu shortcut, and opening Windows settings pages.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs, io};

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, LPARAM, WPARAM};
use windows::Win32::Networking::WinInet::{
    INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED, InternetSetOptionW,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize, IPersistFile,
};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_DWORD, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegDeleteKeyValueW,
    RegDeleteTreeW, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellExecuteW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SW_HIDE, SW_SHOWNORMAL, SendMessageTimeoutW, WM_SETTINGCHANGE,
};
use windows::core::{HSTRING, Interface, PCWSTR, w};

use super::from_wide;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const FIREWALL_RULE_NAME: &str = "Wi-Fi Switcheroo";
const INTERNET_SETTINGS_KEY: PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings");
const ENVIRONMENT_KEY: PCWSTR = w!("Environment");
const APP_STATE_KEY: PCWSTR = w!("Software\\WifiSwitcheroo");
const MANAGED_PROXY_VALUE: PCWSTR = w!("ManagedHotspotProxy");
const MANAGED_CLI_ENV_VALUE: PCWSTR = w!("ManagedHotspotCliEnv");

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("WifiSwitcheroo");
const APP_PATHS_KEY: PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\wifi-switcheroo.exe");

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

pub fn transparent_routing_state_file() -> PathBuf {
    data_dir().join("transparent-routing-state.json")
}

/// True when transparent hotspot L3 routing & NRPT Split-DNS rules have been applied.
pub fn transparent_routing_active() -> bool {
    transparent_routing_state_file().exists()
}

/// One secondary Wi-Fi network's L3 IPv4 routes and Split-DNS domains to apply transparently.
pub struct TransparentRouteSpec<'a> {
    pub network: &'a str,
    pub prefixes: &'a [String],
    pub namespaces: &'a [String],
    pub exact_hosts: &'a [String],
}

/// Prompts for UAC elevation to apply volatile Windows IPv4 routes, secondary Wi-Fi
/// IPv4 Forwarding, and tagged NRPT Split-DNS rules purely from the user's configured
/// secondary-network routes. Fully reversible via [`rollback_transparent_routing`].
pub fn apply_transparent_routing(plans: &[TransparentRouteSpec<'_>]) -> io::Result<()> {
    let dir = data_dir();
    fs::create_dir_all(&dir)?;
    let plan_path = dir.join("transparent-routing-plan.json");
    let state_path = transparent_routing_state_file();
    let script_path = dir.join("transparent-routing-apply.ps1");

    let mut json = String::from("[\n");
    for (i, spec) in plans.iter().enumerate() {
        if i > 0 {
            json.push_str(",\n");
        }
        json.push_str("  {\"network\":");
        push_json_string(&mut json, spec.network);
        json.push_str(",\"prefixes\":");
        push_json_array(&mut json, spec.prefixes);
        json.push_str(",\"namespaces\":");
        push_json_array(&mut json, spec.namespaces);
        json.push_str(",\"exact_hosts\":");
        push_json_array(&mut json, spec.exact_hosts);
        json.push('}');
    }
    json.push_str("\n]\n");
    fs::write(&plan_path, json)?;
    fs::write(&script_path, TRANSPARENT_APPLY_SCRIPT)?;

    let args = format!(
        "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File \"{}\" \
         -PlanPath \"{}\" -StatePath \"{}\"",
        script_path.display(),
        plan_path.display(),
        state_path.display(),
    );
    let args_h = HSTRING::from(args);
    let result =
        unsafe { ShellExecuteW(None, w!("runas"), w!("powershell.exe"), &args_h, None, SW_HIDE) };
    if (result.0 as isize) > 32 {
        Ok(())
    } else {
        Err(io::Error::other("UAC elevation for transparent routing was cancelled or failed"))
    }
}

/// Prompts for UAC elevation to cleanly remove all `wifi-switcheroo-transparent` NRPT rules,
/// remove volatile static routes added by Wi-Fi Switcheroo, and restore adapter Forwarding.
pub fn rollback_transparent_routing() -> io::Result<()> {
    let dir = data_dir();
    fs::create_dir_all(&dir)?;
    let state_path = transparent_routing_state_file();
    let plan_path = dir.join("transparent-routing-plan.json");
    let script_path = dir.join("transparent-routing-rollback.ps1");
    fs::write(&script_path, TRANSPARENT_ROLLBACK_SCRIPT)?;

    let args = format!(
        "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File \"{}\" \
         -StatePath \"{}\" -PlanPath \"{}\"",
        script_path.display(),
        state_path.display(),
        plan_path.display(),
    );
    let args_h = HSTRING::from(args);
    let result =
        unsafe { ShellExecuteW(None, w!("runas"), w!("powershell.exe"), &args_h, None, SW_HIDE) };
    if (result.0 as isize) > 32 {
        Ok(())
    } else {
        Err(io::Error::other("UAC elevation for transparent routing rollback was cancelled"))
    }
}

fn push_json_array(out: &mut String, items: &[String]) {
    out.push('[');
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_string(out, item);
    }
    out.push(']');
}

fn push_json_string(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
}

const TRANSPARENT_APPLY_SCRIPT: &str = r#"param([string]$PlanPath, [string]$StatePath)
$ErrorActionPreference = 'Continue'
$tag = 'wifi-switcheroo-transparent'

# Clean any prior rules from this app first so re-applying is idempotent.
Get-DnsClientNrptRule -ErrorAction SilentlyContinue |
  Where-Object { $_.Comment -eq $tag } |
  ForEach-Object { Remove-DnsClientNrptRule -Name $_.Name -Force -ErrorAction SilentlyContinue }

if (Test-Path $StatePath) {
  try {
    $prev = Get-Content $StatePath -Raw | ConvertFrom-Json
    foreach ($rt in $prev.routes) {
      Remove-NetRoute -DestinationPrefix $rt.prefix -InterfaceIndex ([int]$rt.ifIndex) -NextHop $rt.nextHop -PolicyStore ActiveStore -Confirm:$false -ErrorAction SilentlyContinue
    }
  } catch {}
}

$plans = @(Get-Content $PlanPath -Raw | ConvertFrom-Json)
$ssidToAlias = @{}
$curName = $null
foreach ($line in (netsh wlan show interfaces)) {
  if ($line -match '^\s*Name\s*:\s*(.+)$') { $curName = $Matches[1].Trim() }
  elseif ($curName -and $line -match '^\s*SSID\s*:\s*(.+)$') {
    $s = $Matches[1].Trim()
    if ($s) { $ssidToAlias[$s] = $curName }
  }
}

$state = @{ forwarding = @(); routes = @(); nrpt_comment = $tag }
foreach ($plan in $plans) {
  $net = [string]$plan.network
  if (-not $ssidToAlias.ContainsKey($net)) { continue }
  $alias = $ssidToAlias[$net]
  $ipcfg = Get-NetIPConfiguration -InterfaceAlias $alias -ErrorAction SilentlyContinue
  if (-not $ipcfg) { continue }
  $ifIndex = [int]$ipcfg.InterfaceIndex
  $gw = ($ipcfg.IPv4DefaultGateway | Select-Object -First 1).NextHop
  $dns = @(($ipcfg.DNSServer | Where-Object AddressFamily -eq 2).ServerAddresses | Where-Object { $_ })
  if (-not $gw) { continue }

  $iface = Get-NetIPInterface -InterfaceIndex $ifIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue
  if ($iface) {
    $state.forwarding += @{ ifIndex = $ifIndex; alias = $alias; previous = [string]$iface.Forwarding }
    if ($iface.Forwarding -ne 'Enabled') {
      Set-NetIPInterface -InterfaceIndex $ifIndex -AddressFamily IPv4 -Forwarding Enabled -ErrorAction SilentlyContinue
    }
  }

  $seenPrefixes = @{}
  foreach ($prefix in @($plan.prefixes)) {
    if (-not $prefix -or $seenPrefixes.ContainsKey($prefix)) { continue }
    $seenPrefixes[$prefix] = $true
    if (-not (Get-NetRoute -DestinationPrefix $prefix -InterfaceIndex $ifIndex -ErrorAction SilentlyContinue)) {
      New-NetRoute -DestinationPrefix $prefix -InterfaceIndex $ifIndex -NextHop $gw -RouteMetric 10 -PolicyStore ActiveStore -ErrorAction SilentlyContinue | Out-Null
      $state.routes += @{ prefix = $prefix; ifIndex = $ifIndex; nextHop = $gw }
    }
  }

  if ($dns.Count -gt 0) {
    foreach ($ns in @($plan.namespaces)) {
      if ($ns) {
        Add-DnsClientNrptRule -Namespace $ns -NameServers $dns -Comment $tag -ErrorAction SilentlyContinue | Out-Null
      }
    }
    foreach ($hostName in @($plan.exact_hosts)) {
      if (-not $hostName) { continue }
      $ips = Resolve-DnsName -Name $hostName -Server $dns[0] -Type A -DnsOnly -ErrorAction SilentlyContinue |
        Where-Object { $_.QueryType -eq 'A' -and $_.IPAddress } |
        ForEach-Object { $_.IPAddress }
      foreach ($ip in $ips) {
        if ($ip -like '127.*' -or $ip -like '169.254.*' -or $ip -eq '0.0.0.0') { continue }
        $prefix = "$ip/32"
        if (-not $seenPrefixes.ContainsKey($prefix)) {
          $seenPrefixes[$prefix] = $true
          if (-not (Get-NetRoute -DestinationPrefix $prefix -InterfaceIndex $ifIndex -ErrorAction SilentlyContinue)) {
            New-NetRoute -DestinationPrefix $prefix -InterfaceIndex $ifIndex -NextHop $gw -RouteMetric 10 -PolicyStore ActiveStore -ErrorAction SilentlyContinue | Out-Null
            $state.routes += @{ prefix = $prefix; ifIndex = $ifIndex; nextHop = $gw }
          }
        }
      }
    }
  }
}

$state | ConvertTo-Json -Depth 5 | Set-Content -Path $StatePath -Encoding UTF8
"#;

const TRANSPARENT_ROLLBACK_SCRIPT: &str = r#"param([string]$StatePath, [string]$PlanPath)
$ErrorActionPreference = 'Continue'
$tag = 'wifi-switcheroo-transparent'

Get-DnsClientNrptRule -ErrorAction SilentlyContinue |
  Where-Object { $_.Comment -eq $tag } |
  ForEach-Object { Remove-DnsClientNrptRule -Name $_.Name -Force -ErrorAction SilentlyContinue }

if ($StatePath -and (Test-Path $StatePath)) {
  try {
    $state = Get-Content $StatePath -Raw | ConvertFrom-Json
    foreach ($rt in $state.routes) {
      Remove-NetRoute -DestinationPrefix $rt.prefix -InterfaceIndex ([int]$rt.ifIndex) -NextHop $rt.nextHop -PolicyStore ActiveStore -Confirm:$false -ErrorAction SilentlyContinue
    }
    foreach ($fw in $state.forwarding) {
      Set-NetIPInterface -InterfaceIndex ([int]$fw.ifIndex) -AddressFamily IPv4 -Forwarding $fw.previous -ErrorAction SilentlyContinue
    }
  } catch {}
  Remove-Item $StatePath -Force -ErrorAction SilentlyContinue
}
if ($PlanPath -and (Test-Path $PlanPath)) {
  Remove-Item $PlanPath -Force -ErrorAction SilentlyContinue
}
"#;

pub fn open_path(path: &Path) {
    let target = HSTRING::from(path);
    unsafe { ShellExecuteW(None, w!("open"), &target, None, None, SW_SHOWNORMAL) };
}

fn data_dir() -> PathBuf {
    let folder = env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(env::temp_dir);
    folder.join("wifi-switcheroo")
}

pub fn installed_exe() -> PathBuf {
    let base = env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(env::temp_dir);
    base.join("Programs").join("WifiSwitcheroo").join("wifi-switcheroo.exe")
}

fn start_menu_shortcut() -> Option<PathBuf> {
    let appdata = env::var_os("APPDATA")?;
    Some(
        PathBuf::from(appdata)
            .join("Microsoft\\Windows\\Start Menu\\Programs")
            .join("Wi-Fi Switcheroo.lnk"),
    )
}

/// What Windows should run at sign-in.
fn start_command() -> io::Result<String> {
    Ok(format!("\"{}\"", env::current_exe()?.display()))
}

pub fn starts_with_system() -> bool {
    let mut buffer = [0u16; 1024];
    let mut bytes = size_of_val(&buffer) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            RUN_VALUE,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    result.is_ok() && start_command().is_ok_and(|c| c.eq_ignore_ascii_case(&from_wide(&buffer)))
}

pub fn set_starts_with_system(enabled: bool) -> io::Result<()> {
    let exe = env::current_exe()?;
    set_starts_with_system_for(&exe, enabled)?;
    if enabled {
        let _ = register_start_menu_and_app_path(&exe);
    }
    Ok(())
}

fn set_starts_with_system_for(exe: &Path, enabled: bool) -> io::Result<()> {
    let result = unsafe {
        if enabled {
            let command: Vec<u16> =
                format!("\"{}\"", exe.display()).encode_utf16().chain([0]).collect();
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                RUN_VALUE,
                REG_SZ.0,
                Some(command.as_ptr().cast()),
                size_of_val(&command[..]) as u32,
            )
        } else {
            match RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE) {
                ERROR_FILE_NOT_FOUND => return Ok(()),
                other => other,
            }
        }
    };
    result.ok().map_err(io::Error::other)
}

/// Installs the current executable to `%LOCALAPPDATA%\Programs\WifiSwitcheroo`,
/// creates the Start Menu shortcut so Windows Search finds it, registers App Paths,
/// and enables Start with Windows.
pub fn install() -> io::Result<PathBuf> {
    let current = env::current_exe()?;
    let target = installed_exe();
    if let Some(dir) = target.parent() {
        fs::create_dir_all(dir)?;
    }
    let same = match (fs::canonicalize(&current), fs::canonicalize(&target)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if !same {
        fs::copy(&current, &target)?;
    }
    register_start_menu_and_app_path(&target)?;
    set_starts_with_system_for(&target, true)?;
    Ok(target)
}

/// Removes the Start Menu shortcut, App Paths entry, and Start with Windows registration.
pub fn uninstall() -> io::Result<()> {
    if let Some(lnk) = start_menu_shortcut() {
        let _ = fs::remove_file(lnk);
    }
    let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, APP_PATHS_KEY) };
    set_starts_with_system_for(&installed_exe(), false)?;
    Ok(())
}

fn register_start_menu_and_app_path(target: &Path) -> io::Result<()> {
    if let Some(lnk) = start_menu_shortcut() {
        create_shortcut(&lnk, target)?;
    }
    let exe_wide: Vec<u16> = target.to_string_lossy().encode_utf16().chain([0]).collect();
    unsafe {
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            APP_PATHS_KEY,
            None,
            REG_SZ.0,
            Some(exe_wide.as_ptr().cast()),
            size_of_val(&exe_wide[..]) as u32,
        );
        if let Some(dir) = target.parent() {
            let dir_wide: Vec<u16> = dir.to_string_lossy().encode_utf16().chain([0]).collect();
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                APP_PATHS_KEY,
                w!("Path"),
                REG_SZ.0,
                Some(dir_wide.as_ptr().cast()),
                size_of_val(&dir_wide[..]) as u32,
            );
        }
    }
    Ok(())
}

fn create_shortcut(lnk: &Path, target: &Path) -> io::Result<()> {
    if let Some(dir) = lnk.parent() {
        fs::create_dir_all(dir)?;
    }
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> windows::core::Result<()> {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let target_h = HSTRING::from(target);
            link.SetPath(&target_h)?;
            link.SetIconLocation(&target_h, 0)?;
            link.SetDescription(&HSTRING::from(
                "Wi-Fi Switcheroo - Automatic Wi-Fi switching per app and browser URL",
            ))?;
            if let Some(dir) = target.parent() {
                link.SetWorkingDirectory(&HSTRING::from(dir))?;
            }
            link.cast::<IPersistFile>()?.Save(&HSTRING::from(lnk), true)
        })();
        if init.is_ok() {
            CoUninitialize();
        }
        result.map_err(io::Error::other)
    }
}

/// The page where the user can allow access to Wi-Fi details.
pub fn open_location_settings() {
    open_settings_page("ms-settings:privacy-location");
}

/// The page where the user can enter the address of an automatic proxy setup script.
pub fn open_proxy_settings() {
    open_settings_page("ms-settings:network-proxy");
}

/// The page where the user can turn on Mobile hotspot for other devices.
pub fn open_hotspot_settings() {
    open_settings_page("ms-settings:network-mobilehotspot");
}

/// Whether Windows Defender Firewall has an inbound Allow rule for this program
/// covering both Private and Public (Mobile hotspot) profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirewallState {
    Allowed,
    Missing,
    Unknown,
}

/// Checks whether the `Wi-Fi Switcheroo` inbound firewall rule exists and covers
/// the current executable on both Private and Public profiles.
pub fn firewall_state() -> FirewallState {
    let Ok(exe) = env::current_exe() else { return FirewallState::Unknown };
    let Ok(output) = query_firewall_rule() else { return FirewallState::Unknown };
    parse_firewall_rule(&output, &exe.to_string_lossy())
}

/// Prompts for UAC elevation to allow this program inbound on Private and Public
/// profiles in Windows Defender Firewall using signed `netsh.exe`, restricted to
/// `remote_cidrs` (defaulting to `192.168.137.0/24`) plus `127.0.0.1`.
pub fn allow_in_firewall(remote_cidrs: &[String]) -> io::Result<()> {
    let exe = env::current_exe()?;
    let exe_str = exe.to_string_lossy();
    let remote_ip = firewall_remote_ip(remote_cidrs);
    let rule_exists = query_firewall_rule()
        .is_ok_and(|out| out.to_ascii_lowercase().contains("wi-fi switcheroo"));
    let args = if rule_exists {
        format!(
            "advfirewall firewall set rule name=\"{FIREWALL_RULE_NAME}\" \
             new dir=in action=allow program=\"{exe_str}\" profile=private,public \
             remoteip={remote_ip} enable=yes"
        )
    } else {
        format!(
            "advfirewall firewall add rule name=\"{FIREWALL_RULE_NAME}\" \
             dir=in action=allow program=\"{exe_str}\" profile=private,public \
             remoteip={remote_ip} enable=yes"
        )
    };
    let args_h = HSTRING::from(args);
    let result =
        unsafe { ShellExecuteW(None, w!("runas"), w!("netsh.exe"), &args_h, None, SW_HIDE) };
    if (result.0 as isize) > 32 {
        Ok(())
    } else {
        Err(io::Error::other("Windows Firewall elevation was cancelled or failed"))
    }
}

fn firewall_remote_ip(remote_cidrs: &[String]) -> String {
    let mut entries = vec!["127.0.0.1".to_owned()];
    for cidr in remote_cidrs {
        let trimmed = cidr.trim();
        let safe = !trimmed.is_empty()
            && trimmed != "0.0.0.0/0"
            && trimmed != "::/0"
            && trimmed.chars().all(|c| c.is_ascii_hexdigit() || matches!(c, '.' | ':' | '/'));
        if safe && !entries.iter().any(|existing| existing == trimmed) {
            entries.push(trimmed.to_owned());
        }
    }
    if entries.len() == 1 {
        entries.push("192.168.137.0/24".to_owned());
    }
    entries.join(",")
}

/// Prompts for UAC elevation to remove the `Wi-Fi Switcheroo` inbound rule from
/// Windows Defender Firewall using signed `netsh.exe`.
pub fn remove_from_firewall() -> io::Result<()> {
    let args =
        HSTRING::from(format!("advfirewall firewall delete rule name=\"{FIREWALL_RULE_NAME}\""));
    let result = unsafe { ShellExecuteW(None, w!("runas"), w!("netsh.exe"), &args, None, SW_HIDE) };
    if (result.0 as isize) > 32 {
        Ok(())
    } else {
        Err(io::Error::other("Windows Firewall elevation was cancelled or failed"))
    }
}

fn query_firewall_rule() -> io::Result<String> {
    let output = Command::new("netsh.exe")
        .args([
            "advfirewall",
            "firewall",
            "show",
            "rule",
            &format!("name={FIREWALL_RULE_NAME}"),
            "verbose",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn parse_firewall_rule(output: &str, exe_path: &str) -> FirewallState {
    let lower = output.to_ascii_lowercase();
    let exe_lower = exe_path.to_ascii_lowercase();
    if !lower.contains(&exe_lower) {
        return FirewallState::Missing;
    }
    let has_private_public = (lower.contains("private") && lower.contains("public"))
        || lower.contains("profiles:") && lower.contains("any");
    let enabled = lower.lines().any(|line| {
        let trimmed = line.trim();
        trimmed.starts_with("enabled:") && trimmed.ends_with("yes")
    });
    let allow = lower.lines().any(|line| {
        let trimmed = line.trim();
        trimmed.starts_with("action:") && trimmed.ends_with("allow")
    });
    let scoped_remote = !lower.lines().any(|line| {
        let trimmed = line.trim();
        trimmed.starts_with("remoteip:") && trimmed.ends_with("any")
    });
    if has_private_public && enabled && allow && scoped_remote {
        FirewallState::Allowed
    } else {
        FirewallState::Missing
    }
}

/// Applies Windows per-user system proxy settings (and optional CLI env vars) while
/// connected to a paired hotspot SSID.
pub fn apply_hotspot_proxy(proxy: &str, use_pac: bool, cli_env: bool) -> io::Result<()> {
    let host = proxy.split(':').next().unwrap_or("192.168.137.1");
    if use_pac {
        set_reg_dword(INTERNET_SETTINGS_KEY, w!("ProxyEnable"), 0)?;
        set_reg_sz(
            INTERNET_SETTINGS_KEY,
            w!("AutoConfigURL"),
            &format!("http://{proxy}/proxy.pac"),
        )?;
    } else {
        delete_reg_value(INTERNET_SETTINGS_KEY, w!("AutoConfigURL"))?;
        set_reg_sz(INTERNET_SETTINGS_KEY, w!("ProxyServer"), proxy)?;
        set_reg_sz(
            INTERNET_SETTINGS_KEY,
            w!("ProxyOverride"),
            &format!("localhost;127.0.0.1;{host};<local>"),
        )?;
        set_reg_dword(INTERNET_SETTINGS_KEY, w!("ProxyEnable"), 1)?;
    }
    notify_internet_settings_changed();

    if cli_env {
        let url = format!("http://{proxy}");
        let no_proxy = format!("localhost,127.0.0.1,::1,{host}");
        set_reg_sz(ENVIRONMENT_KEY, w!("HTTP_PROXY"), &url)?;
        set_reg_sz(ENVIRONMENT_KEY, w!("HTTPS_PROXY"), &url)?;
        set_reg_sz(ENVIRONMENT_KEY, w!("NO_PROXY"), &no_proxy)?;
        let existing_wslenv = read_reg_sz(ENVIRONMENT_KEY, w!("WSLENV")).unwrap_or_default();
        let updated_wslenv = merge_wslenv(&existing_wslenv);
        set_reg_sz(ENVIRONMENT_KEY, w!("WSLENV"), &updated_wslenv)?;
        notify_environment_changed();
    }
    let _ = set_reg_dword(APP_STATE_KEY, MANAGED_PROXY_VALUE, 1);
    let _ = set_reg_dword(APP_STATE_KEY, MANAGED_CLI_ENV_VALUE, u32::from(cli_env));
    Ok(())
}

/// Returns `Some(had_cli_env)` if a previous session left a Switcheroo-managed
/// hotspot proxy behind (e.g. after a sudden reboot or crash) so startup can
/// safely self-heal back to Direct without touching user-configured proxies.
pub fn stale_hotspot_proxy() -> Option<bool> {
    if read_reg_dword(APP_STATE_KEY, MANAGED_PROXY_VALUE) != Some(1) {
        return None;
    }
    Some(read_reg_dword(APP_STATE_KEY, MANAGED_CLI_ENV_VALUE) == Some(1))
}

/// Restores Windows per-user proxy to Direct (and optionally clears managed CLI env vars).
pub fn clear_hotspot_proxy(clear_cli_env: bool) -> io::Result<()> {
    set_reg_dword(INTERNET_SETTINGS_KEY, w!("ProxyEnable"), 0)?;
    delete_reg_value(INTERNET_SETTINGS_KEY, w!("AutoConfigURL"))?;
    notify_internet_settings_changed();

    if clear_cli_env {
        delete_reg_value(ENVIRONMENT_KEY, w!("HTTP_PROXY"))?;
        delete_reg_value(ENVIRONMENT_KEY, w!("HTTPS_PROXY"))?;
        delete_reg_value(ENVIRONMENT_KEY, w!("NO_PROXY"))?;
        if let Some(existing_wslenv) = read_reg_sz(ENVIRONMENT_KEY, w!("WSLENV")) {
            let cleaned = strip_wslenv(&existing_wslenv);
            if cleaned.is_empty() {
                delete_reg_value(ENVIRONMENT_KEY, w!("WSLENV"))?;
            } else {
                set_reg_sz(ENVIRONMENT_KEY, w!("WSLENV"), &cleaned)?;
            }
        }
        notify_environment_changed();
    }
    let _ = set_reg_dword(APP_STATE_KEY, MANAGED_PROXY_VALUE, 0);
    let _ = set_reg_dword(APP_STATE_KEY, MANAGED_CLI_ENV_VALUE, 0);
    Ok(())
}

const MANAGED_WSLENV_VARS: [&str; 3] = ["HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY"];

fn merge_wslenv(existing: &str) -> String {
    let mut parts: Vec<String> = existing
        .split(':')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    for var in MANAGED_WSLENV_VARS {
        let present = parts
            .iter()
            .any(|p| p.split('/').next().is_some_and(|name| name.eq_ignore_ascii_case(var)));
        if !present {
            parts.push(var.to_owned());
        }
    }
    parts.join(":")
}

fn strip_wslenv(existing: &str) -> String {
    existing
        .split(':')
        .map(str::trim)
        .filter(|p| {
            !p.is_empty()
                && !p.split('/').next().is_some_and(|name| {
                    MANAGED_WSLENV_VARS.iter().any(|var| name.eq_ignore_ascii_case(var))
                })
        })
        .collect::<Vec<_>>()
        .join(":")
}

fn read_reg_sz(key: PCWSTR, name: PCWSTR) -> Option<String> {
    let mut buffer = [0u16; 2048];
    let mut bytes = size_of_val(&buffer) as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    }
    .is_ok();
    ok.then(|| from_wide(&buffer))
}

fn read_reg_dword(key: PCWSTR, name: PCWSTR) -> Option<u32> {
    let mut value = 0u32;
    let mut bytes = size_of_val(&value) as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut bytes),
        )
    }
    .is_ok();
    ok.then_some(value)
}

fn set_reg_sz(key: PCWSTR, name: PCWSTR, value: &str) -> io::Result<()> {
    let wide: Vec<u16> = value.encode_utf16().chain([0]).collect();
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            REG_SZ.0,
            Some(wide.as_ptr().cast()),
            size_of_val(&wide[..]) as u32,
        )
    }
    .ok()
    .map_err(io::Error::other)
}

fn set_reg_dword(key: PCWSTR, name: PCWSTR, value: u32) -> io::Result<()> {
    let bytes = value.to_ne_bytes();
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            REG_DWORD.0,
            Some(bytes.as_ptr().cast()),
            bytes.len() as u32,
        )
    }
    .ok()
    .map_err(io::Error::other)
}

fn delete_reg_value(key: PCWSTR, name: PCWSTR) -> io::Result<()> {
    match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, name) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        other => other.ok().map_err(io::Error::other),
    }
}

fn notify_internet_settings_changed() {
    unsafe {
        let _ = InternetSetOptionW(None, INTERNET_OPTION_SETTINGS_CHANGED, None, 0);
        let _ = InternetSetOptionW(None, INTERNET_OPTION_REFRESH, None, 0);
    }
}

fn notify_environment_changed() {
    let section = w!("Environment");
    unsafe {
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(section.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            500,
            None,
        );
    }
}

fn open_settings_page(page: &str) {
    let page = HSTRING::from(page);
    unsafe { ShellExecuteW(None, w!("open"), &page, None, None, SW_SHOWNORMAL) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_netsh_firewall_rule_output() {
        let exe = r"C:\Users\me\AppData\Local\Programs\WifiSwitcheroo\wifi-switcheroo.exe";
        let ok = format!(
            "Rule Name: Wi-Fi Switcheroo\nEnabled: Yes\nDirection: In\n\
             Profiles: Private,Public\nRemoteIP: 127.0.0.1,192.168.137.0/24\n\
             Program: {exe}\nAction: Allow\n"
        );
        assert_eq!(parse_firewall_rule(&ok, exe), FirewallState::Allowed);

        let open_remote = ok.replace("127.0.0.1,192.168.137.0/24", "Any");
        assert_eq!(parse_firewall_rule(&open_remote, exe), FirewallState::Missing);

        let private_only = ok.replace("Private,Public", "Private");
        assert_eq!(parse_firewall_rule(&private_only, exe), FirewallState::Missing);

        let wrong_exe = ok.replace(exe, r"C:\Other\wifi-switcheroo.exe");
        assert_eq!(parse_firewall_rule(&wrong_exe, exe), FirewallState::Missing);

        assert_eq!(
            parse_firewall_rule("No rules match the specified criteria.", exe),
            FirewallState::Missing
        );
        assert_eq!(
            firewall_remote_ip(&["192.168.137.0/24".into(), "0.0.0.0/0".into()]),
            "127.0.0.1,192.168.137.0/24"
        );
        assert_eq!(firewall_remote_ip(&[]), "127.0.0.1,192.168.137.0/24");
    }

    #[test]
    fn merges_and_strips_wslenv_cleanly() {
        assert_eq!(merge_wslenv(""), "HTTP_PROXY:HTTPS_PROXY:NO_PROXY");
        assert_eq!(
            merge_wslenv("WT_SESSION:PATH/l"),
            "WT_SESSION:PATH/l:HTTP_PROXY:HTTPS_PROXY:NO_PROXY"
        );
        assert_eq!(
            merge_wslenv("WT_SESSION:HTTP_PROXY:PATH/l"),
            "WT_SESSION:HTTP_PROXY:PATH/l:HTTPS_PROXY:NO_PROXY"
        );
        assert_eq!(
            strip_wslenv("WT_SESSION:HTTP_PROXY:HTTPS_PROXY:NO_PROXY:PATH/l"),
            "WT_SESSION:PATH/l"
        );
        assert_eq!(strip_wslenv("HTTP_PROXY:HTTPS_PROXY:NO_PROXY"), "");
    }
}
