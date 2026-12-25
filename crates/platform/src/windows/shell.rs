//! The tray icon and the event loop of the background program.
//!
//! One hidden window receives everything: app changes, Wi-Fi changes, timers,
//! tray clicks and messages from the settings window. The thread sleeps inside
//! `GetMessageW` whenever there is nothing to do.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Duration;

use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_RESPECT_QUIET_TIME, NIIF_WARNING, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use super::foreground;

pub const SETTINGS_TITLE: &str = "Wi-Fi Switcheroo Settings";

const CLASS: PCWSTR = w!("WifiSwitcherooAgent");
/// Windows accepts a resource number in place of a name. The icon is number 1.
const ICON_RESOURCE: PCWSTR = PCWSTR(std::ptr::without_provenance(1));

const MSG_TRAY: u32 = WM_APP + 1;
const MSG_APP: u32 = WM_APP + 2;
pub(super) const MSG_NETWORK: u32 = WM_APP + 3;
const MSG_SAVED: u32 = WM_APP + 4;
const MSG_OPEN: u32 = WM_APP + 5;

const TIMER_WAKE: usize = 1;
const TIMER_RECHECK_APP: usize = 2;
const RECHECK_APP_MS: u32 = 1000;

/// Something the background program has to react to.
#[derive(Debug)]
pub enum Input {
    AppChanged(Option<PathBuf>, Option<String>),
    NetworkChanged,
    Timer,
    SettingsSaved,
    OpenSettings,
    NotificationClicked,
    Command(u16),
}

pub enum MenuItem {
    Text(String),
    Separator,
    Command { id: u16, label: String, checked: bool },
}

pub trait Handler {
    fn handle(&mut self, input: Input, shell: Shell);
    fn menu(&mut self) -> Vec<MenuItem>;
}

/// Controls the tray icon and the event loop.
#[derive(Clone, Copy)]
pub struct Shell {
    pub(super) window: HWND,
}

struct State {
    handler: RefCell<Box<dyn Handler>>,
    pending: RefCell<VecDeque<Input>>,
    tooltip: RefCell<String>,
    taskbar_created: u32,
}

/// The hook callback gets no context argument, so the window is kept here.
static WINDOW: AtomicIsize = AtomicIsize::new(0);

impl Shell {
    /// Sends `Input::Timer` once after `delay`, replacing any earlier timer.
    pub fn set_timer(self, delay: Option<Duration>) {
        unsafe {
            match delay {
                Some(delay) => {
                    // Round up, so the timer never fires just before it is due.
                    let ms = (delay.as_millis() + 1).min(i32::MAX as u128) as u32;
                    SetTimer(Some(self.window), TIMER_WAKE, ms, None);
                }
                None => {
                    let _ = KillTimer(Some(self.window), TIMER_WAKE);
                }
            }
        }
    }

    pub fn set_tooltip(self, text: &str) {
        if let Some(state) = self.state() {
            state.tooltip.replace(text.to_owned());
        }
        let mut data = self.icon_data();
        data.uFlags = NIF_TIP;
        copy_wide(&mut data.szTip, text);
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    pub fn notify(self, title: &str, text: &str) {
        let mut data = self.icon_data();
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_WARNING | NIIF_RESPECT_QUIET_TIME;
        copy_wide(&mut data.szInfoTitle, title);
        copy_wide(&mut data.szInfo, text);
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    pub fn quit(self) {
        let _ = unsafe { PostMessageW(Some(self.window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }

    fn state(self) -> Option<&'static State> {
        // Set once in `run` and valid until the event loop has ended.
        unsafe { (GetWindowLongPtrW(self.window, GWLP_USERDATA) as *const State).as_ref() }
    }

    fn icon_data(self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: 1,
            ..Default::default()
        }
    }

    fn add_icon(self) {
        let mut data = self.icon_data();
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = MSG_TRAY;
        data.hIcon = load_icon();
        if let Some(state) = self.state() {
            copy_wide(&mut data.szTip, &state.tooltip.borrow());
        }
        let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
    }

    fn send(self, input: Input) {
        let Some(state) = self.state() else { return };
        state.pending.borrow_mut().push_back(input);
        // Some Windows calls deliver new events while an earlier one is still
        // being handled. Those wait in the queue for the outer call.
        let Ok(mut handler) = state.handler.try_borrow_mut() else { return };
        loop {
            let next = state.pending.borrow_mut().pop_front();
            let Some(input) = next else { return };
            handler.handle(input, self);
        }
    }

    fn check_app(self) {
        let (app, url) = foreground::current_app_and_url();
        // A Store app that is still starting has no window of its own yet.
        if app.is_none() {
            unsafe { SetTimer(Some(self.window), TIMER_RECHECK_APP, RECHECK_APP_MS, None) };
        }
        self.send(Input::AppChanged(app, url));
    }

    fn show_menu(self) {
        let Some(state) = self.state() else { return };
        let Ok(items) = state.handler.try_borrow_mut().map(|mut h| h.menu()) else { return };
        // The handler must not stay borrowed here: the menu runs its own event loop.
        let Ok(menu) = (unsafe { CreatePopupMenu() }) else { return };
        let chosen = unsafe {
            for item in &items {
                let _ = match item {
                    MenuItem::Text(text) => {
                        AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &menu_text(text))
                    }
                    MenuItem::Separator => AppendMenuW(menu, MF_SEPARATOR, 0, None),
                    MenuItem::Command { id, label, checked } => {
                        let check = if *checked { MF_CHECKED } else { MF_UNCHECKED };
                        AppendMenuW(menu, MF_STRING | check, *id as usize, &menu_text(label))
                    }
                };
            }
            let mut at = POINT::default();
            let _ = GetCursorPos(&mut at);
            // Without this the menu does not close when clicking elsewhere.
            let _ = SetForegroundWindow(self.window);
            let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
            let chosen = TrackPopupMenu(menu, flags, at.x, at.y, None, self.window, None);
            let _ = DestroyMenu(menu);
            chosen.0
        };
        if chosen != 0 {
            self.send(Input::Command(chosen as u16));
        }
    }
}

/// A single `&` in a menu marks a shortcut key, so names need it doubled.
fn menu_text(text: &str) -> HSTRING {
    HSTRING::from(text.replace('&', "&&"))
}

fn copy_wide(buffer: &mut [u16], text: &str) {
    let last = buffer.len() - 1;
    let mut len = 0;
    for c in text.chars() {
        let mut units = [0; 2];
        let units = c.encode_utf16(&mut units);
        if len + units.len() > last {
            break;
        }
        buffer[len..len + units.len()].copy_from_slice(units);
        len += units.len();
    }
    buffer[len] = 0;
}

fn load_icon() -> HICON {
    unsafe {
        let module = GetModuleHandleW(None).unwrap_or_default();
        let (width, height) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        LoadImageW(Some(module.into()), ICON_RESOURCE, IMAGE_ICON, width, height, LR_SHARED)
            .map(|icon| HICON(icon.0))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default()
    }
}

/// Shows the tray icon and handles events until the user quits.
pub fn run<H: Handler + 'static>(
    tooltip: &str,
    make_handler: impl FnOnce(Shell) -> H,
) -> windows::core::Result<()> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: module.into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&class);
        // Not a message-only window: those miss the "taskbar restarted" broadcast.
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            CLASS,
            w!("Wi-Fi Switcheroo"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module.into()),
            None,
        )?;
        let shell = Shell { window };
        let state = Box::new(State {
            handler: RefCell::new(Box::new(make_handler(shell))),
            pending: RefCell::default(),
            tooltip: RefCell::new(tooltip.to_owned()),
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
        });
        SetWindowLongPtrW(window, GWLP_USERDATA, &*state as *const State as isize);
        WINDOW.store(window.0 as isize, Ordering::Relaxed);

        shell.add_icon();
        // Restoring a minimized window does not count as a foreground change,
        // and switching browser tabs updates the foreground window's title.
        let hooks: Vec<HWINEVENTHOOK> =
            [EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, EVENT_OBJECT_NAMECHANGE]
                .into_iter()
                .map(|event| {
                    SetWinEventHook(event, event, None, Some(app_hook), 0, 0, WINEVENT_OUTOFCONTEXT)
                })
                .filter(|h| !h.is_invalid())
                .collect();
        shell.check_app();

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            DispatchMessageW(&message);
        }
        for hook in hooks {
            let _ = UnhookWinEvent(hook);
        }
        drop(state);
    }
    Ok(())
}

unsafe extern "system" fn app_hook(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _: u32,
    _: u32,
) {
    // Only react to top-level title changes on the active foreground window (e.g. browser tabs).
    if event == EVENT_OBJECT_NAMECHANGE
        && (id_object != OBJID_WINDOW.0
            || id_child != 0
            || hwnd.is_invalid()
            || hwnd != unsafe { GetForegroundWindow() })
    {
        return;
    }
    let window = HWND(WINDOW.load(Ordering::Relaxed) as *mut _);
    // Handled later from the event loop, never in the middle of other work.
    let _ = unsafe { PostMessageW(Some(window), MSG_APP, WPARAM(0), LPARAM(0)) };
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let shell = Shell { window };
    match message {
        WM_TIMER => {
            let _ = unsafe { KillTimer(Some(window), wparam.0) };
            match wparam.0 {
                TIMER_WAKE => shell.send(Input::Timer),
                _ => {
                    let (app, url) = foreground::current_app_and_url();
                    shell.send(Input::AppChanged(app, url));
                }
            }
        }
        MSG_APP => shell.check_app(),
        MSG_NETWORK => shell.send(Input::NetworkChanged),
        MSG_SAVED => shell.send(Input::SettingsSaved),
        MSG_OPEN => shell.send(Input::OpenSettings),
        MSG_TRAY => match lparam.0 as u32 {
            WM_LBUTTONUP => shell.send(Input::OpenSettings),
            WM_RBUTTONUP => shell.show_menu(),
            NIN_BALLOONUSERCLICK => shell.send(Input::NotificationClicked),
            _ => {}
        },
        WM_DESTROY => unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &shell.icon_data());
            SetWindowLongPtrW(window, GWLP_USERDATA, 0);
            PostQuitMessage(0);
        },
        // Explorer restarted, which removes all tray icons.
        _ if shell.state().is_some_and(|s| s.taskbar_created == message) => shell.add_icon(),
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

/// Returns false if the background program is already running.
pub fn claim_single_instance() -> bool {
    claim(w!("Local\\WifiSwitcherooAgent"))
}

/// Returns false, and shows the existing window, if the settings are already open.
pub fn claim_settings_window() -> bool {
    let claimed = claim(w!("Local\\WifiSwitcherooSettings"));
    if !claimed {
        unsafe {
            if let Ok(window) = FindWindowW(None, &HSTRING::from(SETTINGS_TITLE)) {
                if IsIconic(window).as_bool() {
                    let _ = ShowWindow(window, SW_RESTORE);
                }
                let _ = SetForegroundWindow(window);
            }
        }
    }
    claimed
}

fn claim(name: PCWSTR) -> bool {
    unsafe {
        // Deliberately never closed: Windows releases it when the program ends.
        let mutex = CreateMutexW(None, false, name);
        mutex.is_ok() && GetLastError() != ERROR_ALREADY_EXISTS
    }
}

/// Tells the running background program to reload its settings.
pub fn tell_settings_saved() {
    post_to_agent(MSG_SAVED);
}

/// Asks the running background program to open the settings window.
pub fn ask_to_open_settings() {
    post_to_agent(MSG_OPEN);
}

fn post_to_agent(message: u32) {
    unsafe {
        if let Ok(window) = FindWindowW(CLASS, None) {
            // Lets the settings window come to the front.
            let mut process = 0;
            GetWindowThreadProcessId(window, Some(&mut process));
            let _ = AllowSetForegroundWindow(process);
            let _ = PostMessageW(Some(window), message, WPARAM(0), LPARAM(0));
        }
    }
}
