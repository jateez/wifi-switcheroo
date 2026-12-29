//! Which app (and active browser URL, when applicable) is in front.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationValuePattern,
    UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_ListControlTypeId,
    UIA_MenuBarControlTypeId, UIA_TabControlTypeId, UIA_TabItemControlTypeId,
    UIA_TreeControlTypeId, UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetForegroundWindow, GetWindowThreadProcessId,
};
use windows::core::{BOOL, PWSTR};

/// Store apps are drawn inside a window owned by this process.
const STORE_APP_HOST: &str = "ApplicationFrameHost.exe";

const MAX_UIA_DEPTH: usize = 14;
const MAX_UIA_NODES: usize = 160;

thread_local! {
    static UIA: RefCell<Option<IUIAutomation>> = const { RefCell::new(None) };
}

/// Path of the program that owns the window in front.
pub fn current_app() -> Option<PathBuf> {
    app_of_window(unsafe { GetForegroundWindow() })
}

/// Foreground executable path and, if it is a web browser, the active tab URL.
pub fn current_app_and_url() -> (Option<PathBuf>, Option<String>) {
    let hwnd = unsafe { GetForegroundWindow() };
    let app = app_of_window(hwnd);
    let url = app.as_deref().filter(|p| is_browser_exe(p)).and_then(|_| browser_url(hwnd));
    (app, url)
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

fn is_browser_exe(path: &Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()) else {
        return false;
    };
    matches!(
        name.as_str(),
        "chrome.exe"
            | "msedge.exe"
            | "brave.exe"
            | "firefox.exe"
            | "opera.exe"
            | "vivaldi.exe"
            | "arc.exe"
            | "chromium.exe"
            | "zen.exe"
            | "waterfox.exe"
            | "thorium.exe"
            | "floorp.exe"
    )
}

/// Reads the address bar URL of a Chromium or Firefox browser window via Windows UI Automation.
///
/// Traverses only the browser chrome (skipping `UIA_DocumentControlTypeId` web page trees)
/// with a strict depth and node budget so it stays fast and never blocks on complex web pages.
fn browser_url(hwnd: HWND) -> Option<String> {
    if hwnd.is_invalid() {
        return None;
    }
    UIA.with(|slot| {
        let mut guard = slot.borrow_mut();
        if guard.is_none() {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                if let Ok(uia) =
                    CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                {
                    *guard = Some(uia);
                }
            }
        }
        let uia = guard.as_ref()?;
        read_address_bar(uia, hwnd)
    })
}

fn read_address_bar(uia: &IUIAutomation, hwnd: HWND) -> Option<String> {
    unsafe {
        let root = uia.ElementFromHandle(hwnd).ok()?;
        let walker = uia.ControlViewWalker().ok()?;
        let mut queue: VecDeque<(IUIAutomationElement, usize)> = VecDeque::new();
        queue.push_back((root, 0));
        let mut visited = 0usize;
        let mut fallback_edit_url: Option<String> = None;

        while let Some((elem, depth)) = queue.pop_front() {
            visited += 1;
            if visited > MAX_UIA_NODES {
                break;
            }
            let control_type = elem.CurrentControlType().ok();
            // Never descend into web page documents, tab strips, or heavy list/tree/menu subtrees
            // so 30+ open browser tabs never exhaust the node budget before reaching the omnibox.
            if control_type.is_some_and(|ct| {
                [
                    UIA_DocumentControlTypeId,
                    UIA_TabControlTypeId,
                    UIA_TabItemControlTypeId,
                    UIA_ListControlTypeId,
                    UIA_TreeControlTypeId,
                    UIA_MenuBarControlTypeId,
                ]
                .contains(&ct)
            }) {
                continue;
            }
            if control_type == Some(UIA_EditControlTypeId)
                && let Ok(pattern) =
                    elem.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                && let Ok(raw) = pattern.CurrentValue()
            {
                let value = super::from_wide(&raw);
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    let name = elem
                        .CurrentName()
                        .map(|s| super::from_wide(&s).to_ascii_lowercase())
                        .unwrap_or_default();
                    let auto_id = elem
                        .CurrentAutomationId()
                        .map(|s| super::from_wide(&s).to_ascii_lowercase())
                        .unwrap_or_default();
                    let is_address_bar = name.contains("address")
                        || name.contains("url")
                        || name.contains("location")
                        || name.contains("search or enter")
                        || auto_id.contains("urlbar")
                        || auto_id.contains("omnibox")
                        || auto_id.contains("address");
                    if is_address_bar {
                        return Some(trimmed.to_owned());
                    }
                    if fallback_edit_url.is_none() && looks_like_url(trimmed) {
                        fallback_edit_url = Some(trimmed.to_owned());
                    }
                }
            }
            if depth >= MAX_UIA_DEPTH {
                continue;
            }
            let mut child = walker.GetFirstChildElement(&elem).ok();
            while let Some(current) = child {
                let next = walker.GetNextSiblingElement(&current).ok();
                queue.push_back((current, depth + 1));
                child = next;
            }
        }
        fallback_edit_url
    }
}

fn looks_like_url(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    !lower.contains(' ')
        && (lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("localhost")
            || lower.contains('.'))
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

pub(super) fn process_path(id: u32) -> Option<PathBuf> {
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
