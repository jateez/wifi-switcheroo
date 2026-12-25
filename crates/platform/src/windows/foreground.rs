//! Which app is in front.

use std::path::PathBuf;

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetForegroundWindow, GetWindowThreadProcessId,
};
use windows::core::{BOOL, PWSTR};

/// Store apps are drawn inside a window owned by this process.
const STORE_APP_HOST: &str = "ApplicationFrameHost.exe";

/// Path of the program that owns the window in front.
pub fn current_app() -> Option<PathBuf> {
    app_of_window(unsafe { GetForegroundWindow() })
}

pub fn app_of_window(window: HWND) -> Option<PathBuf> {
    if window.is_invalid() {
        return None;
    }
    let host = process_id(window)?;
    let path = process_path(host)?;
    let is_store_host =
        path.file_name().is_some_and(|name| name.eq_ignore_ascii_case(STORE_APP_HOST));
    if !is_store_host {
        return Some(path);
    }
    // The real app is the first child window that belongs to another process.
    let mut search = ChildSearch { host, found: None };
    unsafe {
        let _ = EnumChildWindows(
            Some(window),
            Some(find_other_process),
            LPARAM(&mut search as *mut ChildSearch as isize),
        );
    }
    process_path(search.found?)
}

struct ChildSearch {
    host: u32,
    found: Option<u32>,
}

unsafe extern "system" fn find_other_process(window: HWND, data: LPARAM) -> BOOL {
    let search = unsafe { &mut *(data.0 as *mut ChildSearch) };
    match process_id(window) {
        Some(id) if id != search.host => {
            search.found = Some(id);
            false.into()
        }
        _ => true.into(),
    }
}

fn process_id(window: HWND) -> Option<u32> {
    let mut id = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut id)) };
    (id != 0).then_some(id)
}

fn process_path(id: u32) -> Option<PathBuf> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id).ok()?;
        let mut buffer = [0u16; 1024];
        let mut len = buffer.len() as u32;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        result.ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(&buffer[..len as usize])))
    }
}
