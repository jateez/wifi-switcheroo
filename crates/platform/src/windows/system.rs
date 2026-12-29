//! Settings folder, start with Windows, Start Menu shortcut, and opening Windows settings pages.

use std::path::{Path, PathBuf};
use std::{env, fs, io};

use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize, IPersistFile,
};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW,
    RegSetKeyValueW,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellExecuteW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, Interface, PCWSTR, w};

use super::from_wide;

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

fn open_settings_page(page: &str) {
    let page = HSTRING::from(page);
    unsafe { ShellExecuteW(None, w!("open"), &page, None, None, SW_SHOWNORMAL) };
}
