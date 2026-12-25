//! Open apps and their display names, for the settings window.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr;

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetWindowLongPtrW, GetWindowTextLengthW, IsWindowVisible,
    WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, HSTRING, w};

use super::foreground::app_of_window;

/// Programs with a window on screen or in the taskbar, sorted by name.
pub fn open_apps() -> Vec<(String, PathBuf)> {
    let mut windows: Vec<HWND> = Vec::new();
    let _ = unsafe {
        EnumWindows(Some(collect_window), LPARAM(&mut windows as *mut Vec<HWND> as isize))
    };
    let own = std::env::current_exe().ok();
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
        let text = super::from_wide(std::slice::from_raw_parts(text as *const u16, len));
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}
