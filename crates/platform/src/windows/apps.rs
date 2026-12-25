//! Open, frequently used, and installed apps for the settings window.

use std::collections::HashSet;
use std::env;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;

use windows::Win32::Foundation::{ERROR_NO_MORE_ITEMS, HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_BINARY, REG_SZ, REG_VALUE_TYPE,
    RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegGetValueW, RegOpenKeyExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetWindowLongPtrW, GetWindowTextLengthW, IsWindowVisible,
    WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, HSTRING, PCWSTR, PWSTR, w};

use super::foreground::app_of_window;
use super::from_wide;

const USER_ASSIST_KEY: PCWSTR = w!(
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\UserAssist\\{CEBFF5CD-ACE2-4F4F-9178-9926F41749EA}\\Count"
);
const MUI_CACHE_KEY: PCWSTR =
    w!("Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\Shell\\MuiCache");
const STORE_PACKAGES_KEY: PCWSTR = w!(
    "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\Repository\\Packages"
);
const UNINSTALL_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall");
const UNINSTALL_WOW64_KEY: PCWSTR =
    w!("Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall");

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

/// Programs with a window on screen or in the taskbar, sorted by name.
pub fn open_apps() -> Vec<(String, PathBuf)> {
    let mut windows: Vec<HWND> = Vec::new();
    let _ = unsafe {
        EnumWindows(Some(collect_window), LPARAM(&mut windows as *mut Vec<HWND> as isize))
    };
    let own = env::current_exe().ok();
    let mut paths: Vec<PathBuf> = windows
        .into_iter()
        .filter_map(app_of_window)
        .filter(|path| Some(path) != own.as_ref())
        .collect();
    paths.sort();
    paths.dedup();
    let mut apps: Vec<_> = paths.into_iter().map(|path| (app_name(&path), path)).collect();
    apps.sort_by_key(|(name, _)| name.to_lowercase());
    apps
}

/// Discovers open windows, most/recently used apps (from agent history + Windows UserAssist),
/// and installed desktop & Microsoft Store apps (e.g. WhatsApp, Windows Terminal, DBX, Zed).
pub fn discover_apps(agent_recents: &[PathBuf]) -> DiscoveredApps {
    let own = env::current_exe().ok().map(|p| path_key(&p));
    let mut seen = HashSet::new();
    if let Some(own_key) = own {
        seen.insert(own_key);
    }

    // 1. Currently open windows.
    let mut open = Vec::new();
    for (name, path) in open_apps() {
        if seen.insert(path_key(&path)) {
            open.push(AppEntry { name, path });
        }
    }

    // 2. Most & recently used apps: agent foreground history + Windows UserAssist.
    let mut frequent = Vec::new();
    for path in agent_recents {
        if frequent.len() >= MAX_FREQUENT {
            break;
        }
        if is_useful_app_path(path) && path.is_file() && seen.insert(path_key(path)) {
            frequent.push(AppEntry { name: app_name(path), path: path.clone() });
        }
    }
    for path in user_assist_apps() {
        if frequent.len() >= MAX_FREQUENT {
            break;
        }
        if is_useful_app_path(&path) && path.is_file() && seen.insert(path_key(&path)) {
            frequent.push(AppEntry { name: app_name(&path), path });
        }
    }

    // 3. Installed apps: Store/MSIX packages, Uninstall entries, MuiCache, %LOCALAPPDATA%\Programs.
    let mut installed = Vec::new();
    let mut push_installed = |path: PathBuf, fallback_name: Option<String>| {
        if !is_useful_app_path(&path) || !path.is_file() {
            return;
        }
        if !seen.insert(path_key(&path)) {
            return;
        }
        let name = file_description(&path)
            .or_else(|| fallback_name.filter(|n| !n.trim().is_empty()))
            .or_else(|| Some(path.file_stem()?.to_string_lossy().into_owned()))
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        installed.push(AppEntry { name, path });
    };

    for (name, path) in store_apps() {
        push_installed(path, name);
    }
    for (name, path) in uninstall_apps() {
        push_installed(path, name);
    }
    for (name, path) in local_programs_apps() {
        push_installed(path, name);
    }
    for (name, path) in common_dev_tool_apps() {
        push_installed(path, name);
    }
    for (name, path) in mui_cache_apps() {
        push_installed(path, name);
    }

    installed.sort_by_key(|entry| entry.name.to_lowercase());
    DiscoveredApps { open, frequent, installed }
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

/// RAII wrapper for an open registry key.
struct RegKey(HKEY);

impl RegKey {
    fn open(root: HKEY, subkey: PCWSTR) -> Option<Self> {
        let mut handle = HKEY::default();
        unsafe { RegOpenKeyExW(root, subkey, Some(0), KEY_READ, &mut handle) }
            .ok()
            .ok()
            .map(|()| Self(handle))
    }

    fn open_str(root: HKEY, subkey: &str) -> Option<Self> {
        let wide = HSTRING::from(subkey);
        Self::open(root, PCWSTR(wide.as_ptr()))
    }

    fn read_string(&self, value_name: PCWSTR) -> Option<String> {
        let mut buf = [0u16; 1024];
        let mut bytes = size_of_val(&buf) as u32;
        let status = unsafe {
            RegGetValueW(
                self.0,
                None,
                value_name,
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        status.ok().ok().map(|()| from_wide(&buf))
    }
}

impl Drop for RegKey {
    fn drop(&mut self) {
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

/// Windows Explorer's UserAssist table: real launch count & last-used timestamp per app.
fn user_assist_apps() -> Vec<PathBuf> {
    let Some(key) = RegKey::open(HKEY_CURRENT_USER, USER_ASSIST_KEY) else {
        return Vec::new();
    };
    let mut ranked: Vec<(u32, u64, PathBuf)> = Vec::new();
    let mut index = 0u32;
    let mut name_buf = [0u16; 1024];
    let mut data_buf = [0u8; 128];
    loop {
        let mut name_len = name_buf.len() as u32;
        let mut data_len = data_buf.len() as u32;
        let mut value_type = 0u32;
        let status = unsafe {
            RegEnumValueW(
                key.0,
                index,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut value_type),
                Some(data_buf.as_mut_ptr()),
                Some(&mut data_len),
            )
        };
        index += 1;
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status.is_err() || REG_VALUE_TYPE(value_type) != REG_BINARY {
            continue;
        }
        let raw_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        let decoded = rot13(&raw_name);
        let Some(path) = resolve_user_assist_path(&decoded) else { continue };
        let data = &data_buf[..data_len as usize];
        let run_count =
            data.get(4..8).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes).unwrap_or(0);
        let last_exec =
            data.get(60..68).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes).unwrap_or(0);
        if run_count > 0 || last_exec > 0 {
            ranked.push((run_count, last_exec, path));
        }
    }
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    ranked.into_iter().map(|(_, _, path)| path).collect()
}

/// Microsoft Store / MSIX packages installed for the current user (WhatsApp, Windows Terminal, etc.).
fn store_apps() -> Vec<(Option<String>, PathBuf)> {
    let Some(root) = RegKey::open(HKEY_CURRENT_USER, STORE_PACKAGES_KEY) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut index = 0u32;
    let mut name_buf = [0u16; 512];
    loop {
        let mut name_len = name_buf.len() as u32;
        let status = unsafe {
            RegEnumKeyExW(
                root.0,
                index,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            )
        };
        index += 1;
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status.is_err() {
            continue;
        }
        let pkg_id = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        if is_system_store_package(&pkg_id) {
            continue;
        }
        let Some(pkg_key) = RegKey::open_str(root.0, &pkg_id) else { continue };
        let Some(root_folder) = pkg_key.read_string(w!("PackageRootFolder")) else { continue };
        let manifest_path = Path::new(&root_folder).join("AppxManifest.xml");
        let Ok(manifest) = fs::read_to_string(&manifest_path) else { continue };
        let Some(rel_exe) = extract_manifest_executable(&manifest) else { continue };
        let exe_path = Path::new(&root_folder).join(rel_exe);
        let display_name = pkg_key
            .read_string(w!("DisplayName"))
            .filter(|n| !n.is_empty() && !n.starts_with("ms-resource:") && !n.starts_with("@{"));
        found.push((display_name, exe_path));
    }
    found
}

/// Apps registered in Windows Uninstall keys (DBX, DBeaver, Discord, VS Code, etc.).
fn uninstall_apps() -> Vec<(Option<String>, PathBuf)> {
    let roots = [
        (HKEY_CURRENT_USER, UNINSTALL_KEY),
        (HKEY_LOCAL_MACHINE, UNINSTALL_KEY),
        (HKEY_LOCAL_MACHINE, UNINSTALL_WOW64_KEY),
    ];
    let mut found = Vec::new();
    for (hive, subkey) in roots {
        let Some(root) = RegKey::open(hive, subkey) else { continue };
        let mut index = 0u32;
        let mut name_buf = [0u16; 512];
        loop {
            let mut name_len = name_buf.len() as u32;
            let status = unsafe {
                RegEnumKeyExW(
                    root.0,
                    index,
                    Some(PWSTR(name_buf.as_mut_ptr())),
                    &mut name_len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            index += 1;
            if status == ERROR_NO_MORE_ITEMS {
                break;
            }
            if status.is_err() {
                continue;
            }
            let entry = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let Some(item_key) = RegKey::open_str(root.0, &entry) else { continue };
            let display_name = item_key.read_string(w!("DisplayName")).filter(|n| !n.is_empty());
            if let Some(icon) = item_key.read_string(w!("DisplayIcon"))
                && let Some(exe) = parse_icon_exe_path(&icon)
            {
                found.push((display_name, exe));
            }
        }
    }
    found
}

/// User-scoped apps installed under `%LOCALAPPDATA%\Programs` (Zed, VS Code, Qurir, etc.).
fn local_programs_apps() -> Vec<(Option<String>, PathBuf)> {
    let Some(local) = env::var_os("LOCALAPPDATA") else {
        return Vec::new();
    };
    let programs = PathBuf::from(local).join("Programs");
    let Ok(entries) = fs::read_dir(programs) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            found.push((None, path));
        } else if path.is_dir()
            && let Ok(children) = fs::read_dir(&path)
        {
            for child in children.flatten() {
                let child_path = child.path();
                if child_path.is_file()
                    && child_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                {
                    found.push((None, child_path));
                }
            }
        }
    }
    found
}

/// Scans common dev tool, API client, database, and browser install locations
/// (VS Code, DBeaver, Postman, Bruno, Apidog, DBX, Cursor, Insomnia, Discord, etc.).
fn common_dev_tool_apps() -> Vec<(Option<String>, PathBuf)> {
    let mut found = Vec::new();
    let mut scan_dir = |dir: PathBuf, max_depth: usize| {
        scan_exes(&dir, max_depth, &mut found);
    };

    if let Some(local) = env::var_os("LOCALAPPDATA") {
        let local = PathBuf::from(local);
        const LOCAL_FOLDERS: &[&str] = &[
            "DBX",
            "Postman",
            "bruno",
            "Bruno",
            "Apidog",
            "Insomnia",
            "Discord",
            "slack",
            "Cursor",
            "Windsurf",
            "GitHubDesktop",
            "Notion",
            "Linear",
            "MongoDBCompass",
            "TablePlus",
            "Programs\\bruno",
            "Programs\\apidog",
            "Programs\\Microsoft VS Code",
            "Programs\\cursor",
            "Programs\\Zed",
            "Programs\\Qurir",
            "Programs\\mencatat",
            "Programs\\Snappingshot",
            "Programs\\antigravity",
        ];
        for folder in LOCAL_FOLDERS {
            let dir = local.join(folder);
            if dir.is_dir() {
                scan_dir(dir, 2);
            }
        }
    }

    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        let Some(base) = env::var_os(var) else { continue };
        let base = PathBuf::from(base);
        const PROGRAM_FOLDERS: &[&str] = &[
            "DBeaver",
            "Microsoft VS Code",
            "Postman",
            "Bruno",
            "Apidog",
            "Insomnia",
            "TablePlus",
            "HeidiSQL",
            "pgAdmin 4",
            "MongoDB Compass",
            "Docker\\Docker",
            "Sublime Text",
            "Google\\Chrome\\Application",
            "BraveSoftware\\Brave-Browser\\Application",
            "Mozilla Firefox",
            "Microsoft\\Edge\\Application",
            "JetBrains",
            "PuTTY",
            "WinSCP",
            "FileZilla FTP Client",
        ];
        for folder in PROGRAM_FOLDERS {
            let dir = base.join(folder);
            if dir.is_dir() {
                scan_dir(dir, 2);
            }
        }
    }

    found
}

fn scan_exes(dir: &Path, depth: usize, out: &mut Vec<(Option<String>, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
                out.push((None, path));
            }
        } else if depth > 1 && path.is_dir() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            // Descend into versioned Electron/JetBrains folders (`app-*`, `bin`) without walking whole trees.
            if name.starts_with("app-")
                || name == "bin"
                || name.starts_with("datagrip")
                || name.starts_with("intellij")
                || name.starts_with("pycharm")
                || name.starts_with("goland")
                || name.starts_with("rustrover")
                || name.starts_with("webstorm")
            {
                scan_exes(&path, depth - 1, out);
            }
        }
    }
}

/// Friendly app names cached by Windows Shell (`MuiCache`).
fn mui_cache_apps() -> Vec<(Option<String>, PathBuf)> {
    let Some(key) = RegKey::open(HKEY_CURRENT_USER, MUI_CACHE_KEY) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut index = 0u32;
    let mut name_buf = [0u16; 1024];
    let mut data_buf = [0u8; 512];
    loop {
        let mut name_len = name_buf.len() as u32;
        let mut data_len = data_buf.len() as u32;
        let mut value_type = 0u32;
        let status = unsafe {
            RegEnumValueW(
                key.0,
                index,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut value_type),
                Some(data_buf.as_mut_ptr()),
                Some(&mut data_len),
            )
        };
        index += 1;
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status.is_err() || REG_VALUE_TYPE(value_type) != REG_SZ {
            continue;
        }
        let value_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        let Some(exe_str) = value_name.strip_suffix(".FriendlyAppName") else { continue };
        let path = PathBuf::from(exe_str);
        let wide: Vec<u16> = data_buf[..data_len as usize]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| u16::from_le_bytes(pair))
            .collect();
        let friendly = from_wide(&wide);
        let friendly = (!friendly.trim().is_empty()).then_some(friendly);
        found.push((friendly, path));
    }
    found
}

fn rot13(input: &str) -> String {
    input
        .chars()
        .map(|c| match c {
            'a'..='m' | 'A'..='M' => ((c as u8) + 13) as char,
            'n'..='z' | 'N'..='Z' => ((c as u8) - 13) as char,
            other => other,
        })
        .collect()
}

fn resolve_user_assist_path(decoded: &str) -> Option<PathBuf> {
    if !decoded.to_ascii_lowercase().ends_with(".exe") {
        return None;
    }
    let known_folders: [(&str, &str); 7] = [
        ("{6D809377-6AF0-444B-8957-A3773F02200E}", "ProgramFiles"),
        ("{905E63B6-C1BF-494E-B29C-65B732D3D21A}", "ProgramFiles"),
        ("{7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E}", "ProgramFiles(x86)"),
        ("{F1B32785-6FBA-4FCF-9D55-7B8E7F157091}", "LOCALAPPDATA"),
        ("{3EB685DB-65F9-4CF6-A03A-E3EF65729F3D}", "APPDATA"),
        ("{5E6C858F-0E22-4760-9AFE-EA3317B67173}", "USERPROFILE"),
        ("{F38BF404-1D43-42F2-9305-67DE0B28FC23}", "SystemRoot"),
    ];
    for (guid, var) in known_folders {
        if let Some(rest) = decoded.strip_prefix(guid) {
            let base = env::var_os(var)?;
            let rest = rest.trim_start_matches(['\\', '/']);
            return Some(PathBuf::from(base).join(rest));
        }
    }
    // Plain absolute Windows path (e.g. `C:\...`).
    if decoded.len() >= 3 && decoded.as_bytes()[1] == b':' {
        Some(PathBuf::from(decoded))
    } else {
        None
    }
}

fn parse_icon_exe_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    let without_index = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next()?
    } else {
        trimmed.split(',').next()?
    };
    let cleaned = without_index.trim();
    cleaned.to_ascii_lowercase().ends_with(".exe").then(|| PathBuf::from(cleaned))
}

fn extract_manifest_executable(manifest: &str) -> Option<&str> {
    let mut rest = manifest;
    while let Some(pos) = rest.find("<Application") {
        rest = &rest[pos + "<Application".len()..];
        let end = rest.find('>')?;
        let tag = &rest[..end];
        if let Some(exec_pos) = tag.find("Executable=\"") {
            let after = &tag[exec_pos + "Executable=\"".len()..];
            if let Some(quote) = after.find('"') {
                let exe = &after[..quote];
                if exe.to_ascii_lowercase().ends_with(".exe") {
                    return Some(exe);
                }
            }
        }
    }
    None
}

fn is_system_store_package(pkg_id: &str) -> bool {
    let lower = pkg_id.to_ascii_lowercase();
    if lower.contains("_neutral_split") || lower.contains("_neutral_~_") {
        return true;
    }
    const SKIP_PREFIXES: &[&str] = &[
        "microsoft.vclibs",
        "microsoft.ui.xaml",
        "microsoft.net.",
        "microsoft.windowsappruntime",
        "microsoft.directx",
        "microsoft.services.",
        "microsoft.advertising",
        "microsoft.languageexperiencepack",
        "microsoft.desktopappinstaller",
        "microsoft.heif",
        "microsoft.hevc",
        "microsoft.vp9",
        "microsoft.webmedia",
        "microsoft.webp",
        "microsoft.rawimage",
        "microsoft.av1",
        "microsoft.mpeg2",
        "microsoft.storepurchase",
        "microsoft.sechealthui",
        "microsoft.aad.",
        "microsoft.accountscontrol",
        "microsoft.bioenrollment",
        "microsoft.creddialoghost",
        "microsoft.ecapp",
        "microsoft.lockapp",
        "microsoft.win32webviewhost",
        "microsoft.windows.shellexperiencehost",
        "microsoft.windows.startmenuexperiencehost",
        "microsoft.windows.search",
        "microsoft.windows.cloudexperiencehost",
        "microsoft.windows.apprep",
        "microsoft.windows.assignedaccesslockapp",
        "microsoft.windows.calling",
        "microsoft.windows.capturepicker",
        "microsoft.windows.contentdeliverymanager",
        "microsoft.windows.narratorquickstart",
        "microsoft.windows.oobenetwork",
        "microsoft.windows.parentalcontrols",
        "microsoft.windows.peoplesexperiencehost",
        "microsoft.windows.pinningconfirmationdialog",
        "microsoft.windows.sechealthui",
        "microsoft.windows.xgpuejectdialog",
        "microsoft.xboxgamingoverlay",
        "microsoft.xboxidentityprovider",
        "microsoft.xboxspeechtotextoverlay",
        "microsoft.winget.",
        "windows.",
        "microsoftwindows.",
        "ncsiuwpapp",
        "1527c705-839a-4832-9118-54d4bd6a0c89",
        "c5e2524a-ea46-4f67-841f-6a9465d9d515",
        "e2a4f912-2574-4a75-9bb0-0d023378592b",
        "f46d4000-fd22-4db4-ac8e-4e1ddde828fe",
    ];
    SKIP_PREFIXES.iter().any(|prefix| lower.starts_with(prefix))
}

/// Filters out installers, updaters, temp binaries, and Windows system plumbing.
fn is_useful_app_path(path: &Path) -> bool {
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
        return false;
    }
    let full = path.to_string_lossy().to_ascii_lowercase();
    const SKIP_DIRS: &[&str] = &[
        "\\temp\\",
        "\\tmp\\",
        "\\downloads\\",
        "\\windows\\system32\\",
        "\\windows\\syswow64\\",
        "\\windows\\winsxs\\",
        "\\windows\\servicing\\",
        "\\microsoft.net\\",
        "\\squirreltemp\\",
        "\\node_modules\\",
        "\\.cargo\\",
        "\\.rustup\\",
        "\\recycle.bin\\",
    ];
    if SKIP_DIRS.iter().any(|dir| full.contains(dir)) {
        return false;
    }
    let Some(file_name) = path.file_name().map(|f| f.to_string_lossy().to_ascii_lowercase()) else {
        return false;
    };
    const SKIP_NAME_PARTS: &[&str] = &[
        "unins",
        "uninstall",
        "setup",
        "installer",
        "updater",
        "auto_update",
        "crashpad",
        "crashhandler",
        "crashreporter",
        "elevate",
        "squirrel",
        "helper.exe",
        "update.exe",
    ];
    !SKIP_NAME_PARTS.iter().any(|part| file_name.contains(part))
}

unsafe extern "system" fn collect_window(window: HWND, data: LPARAM) -> BOOL {
    if unsafe { is_app_window(window) } {
        unsafe { &mut *(data.0 as *mut Vec<HWND>) }.push(window);
    }
    true.into()
}

unsafe fn is_app_window(window: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(window).as_bool() || GetWindowTextLengthW(window) == 0 {
            return false;
        }
        if GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
            return false;
        }
        // Suspended Store apps keep a window that is "visible" but never shown.
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        );
        cloaked == 0
    }
}

/// The name the program gives itself ("Google Chrome"), or its file name.
pub fn app_name(path: &Path) -> String {
    file_description(path)
        .or_else(|| Some(path.file_stem()?.to_string_lossy().into_owned()))
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn file_description(path: &Path) -> Option<String> {
    let file = HSTRING::from(path.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(&file, None);
        if size == 0 {
            return None;
        }
        let mut info = vec![0u8; size as usize];
        GetFileVersionInfoW(&file, None, size, info.as_mut_ptr().cast()).ok()?;
        let query = |key: &HSTRING| {
            let mut value: *mut c_void = ptr::null_mut();
            let mut len = 0;
            VerQueryValueW(info.as_ptr().cast(), key, &mut value, &mut len)
                .as_bool()
                .then_some((value, len as usize))
                .filter(|(value, len)| !value.is_null() && *len > 0)
        };
        let (languages, bytes) =
            query(&HSTRING::from_wide(w!("\\VarFileInfo\\Translation").as_wide()))?;
        if bytes < 4 {
            return None;
        }
        let [language, codepage] = ptr::read_unaligned(languages as *const [u16; 2]);
        let key = format!("\\StringFileInfo\\{language:04x}{codepage:04x}\\FileDescription");
        let (text, len) = query(&HSTRING::from(key))?;
        let text = from_wide(std::slice::from_raw_parts(text as *const u16, len));
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rot13_decodes_user_assist_paths() {
        let encoded = r"P:\Hfref\zr\NccQngn\Ybpny\QOK\qok.rkr";
        assert_eq!(rot13(encoded), r"C:\Users\me\AppData\Local\DBX\dbx.exe");
    }

    #[test]
    fn parses_display_icon_paths() {
        assert_eq!(
            parse_icon_exe_path(r#""C:\Users\me\AppData\Local\DBX\dbx.exe",0"#),
            Some(PathBuf::from(r"C:\Users\me\AppData\Local\DBX\dbx.exe"))
        );
        assert_eq!(
            parse_icon_exe_path(r"C:\Program Files\Zed\Zed.exe,0"),
            Some(PathBuf::from(r"C:\Program Files\Zed\Zed.exe"))
        );
        assert_eq!(parse_icon_exe_path(r"C:\Apps\app.ico"), None);
    }

    #[test]
    fn extracts_store_manifest_executable() {
        let xml = r#"<Package><Applications>
            <Application Id="App" Executable="WhatsApp.Root.exe" EntryPoint="Windows.FullTrustApplication">
            </Application>
        </Applications></Package>"#;
        assert_eq!(extract_manifest_executable(xml), Some("WhatsApp.Root.exe"));
    }

    #[test]
    fn filters_installers_and_keeps_real_apps() {
        assert!(is_useful_app_path(Path::new(r"C:\Users\me\AppData\Local\DBX\dbx.exe")));
        assert!(is_useful_app_path(Path::new(r"C:\Users\me\AppData\Local\Programs\Zed\Zed.exe")));
        assert!(is_useful_app_path(Path::new(
            r"C:\Program Files\WindowsApps\5319275A.WhatsAppDesktop_2.2649.103.0_x64__cv1g1gvanyjgm\WhatsApp.Root.exe"
        )));
        assert!(!is_useful_app_path(Path::new(r"C:\Users\me\Downloads\DBX_0.6.33_x64-setup.exe")));
        assert!(!is_useful_app_path(Path::new(
            r"C:\Users\me\AppData\Local\Programs\Zed\tools\auto_update_helper.exe"
        )));
        assert!(!is_useful_app_path(Path::new(r"C:\Users\me\AppData\Local\DBX\uninstall.exe")));
    }
}
