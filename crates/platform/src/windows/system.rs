//! Settings folder, start with Windows, and opening Windows settings pages.

use std::path::PathBuf;
use std::{env, io};

use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

use super::from_wide;

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("WifiSwitcheroo");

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
    let result = unsafe {
        if enabled {
            let command: Vec<u16> = start_command()?.encode_utf16().chain([0]).collect();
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

/// The page where the user can allow access to Wi-Fi details.
pub fn open_location_settings() {
    let page = HSTRING::from("ms-settings:privacy-location");
    unsafe { ShellExecuteW(None, w!("open"), &page, None, None, SW_SHOWNORMAL) };
}
