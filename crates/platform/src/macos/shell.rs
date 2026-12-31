//! The macOS menu bar icon (`NSStatusBar`) and event loop of the background agent.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSControlStateValueOff, NSControlStateValueOn,
    NSImage, NSMenu, NSMenuDelegate, NSMenuItem, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{MainThreadMarker, NSObjectProtocol, NSString, NSTimer};

use super::{foreground, system};

pub const SETTINGS_TITLE: &str = "Wi-Fi Switcheroo Settings";

const TICK_INTERVAL_SECS: f64 = 0.25;
const APP_POLL_INTERVAL: Duration = Duration::from_millis(600);

/// Something the background program has to react to.
#[derive(Debug)]
#[allow(dead_code)]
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

struct SharedQueue {
    events: Mutex<VecDeque<Input>>,
    timer_due: Mutex<Option<Instant>>,
    tooltip: Mutex<Option<String>>,
    quitting: Mutex<bool>,
}

impl SharedQueue {
    fn new() -> Self {
        Self {
            events: Mutex::new(VecDeque::new()),
            timer_due: Mutex::new(None),
            tooltip: Mutex::new(None),
            quitting: Mutex::new(false),
        }
    }
}

static QUEUE: OnceLock<SharedQueue> = OnceLock::new();

fn queue() -> &'static SharedQueue {
    QUEUE.get_or_init(SharedQueue::new)
}

/// Controls the menu bar item and background event loop.
#[derive(Clone, Copy)]
pub struct Shell;

impl Shell {
    pub(super) fn post(self, input: Input) {
        queue().events.lock().unwrap_or_else(PoisonError::into_inner).push_back(input);
    }

    pub fn set_timer(self, delay: Option<Duration>) {
        let due = delay.map(|d| Instant::now() + d);
        *queue().timer_due.lock().unwrap_or_else(PoisonError::into_inner) = due;
    }

    pub fn set_tooltip(self, text: &str) {
        *queue().tooltip.lock().unwrap_or_else(PoisonError::into_inner) = Some(text.to_owned());
    }

    pub fn notify(self, title: &str, text: &str) {
        let script = format!(
            "display notification \"{}\" with title \"{}\"",
            escape_applescript(text),
            escape_applescript(title)
        );
        let _ = Command::new("osascript").args(["-e", &script]).spawn();
    }

    pub fn quit(self) {
        *queue().quitting.lock().unwrap_or_else(PoisonError::into_inner) = true;
    }
}

struct DelegateIvars {
    handler: RefCell<Box<dyn Handler>>,
    status_item: Retained<NSStatusItem>,
    last_app: RefCell<(Option<PathBuf>, Option<String>)>,
    last_app_check: RefCell<Instant>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    struct StatusDelegate;

    unsafe impl NSObjectProtocol for StatusDelegate {}

    unsafe impl NSMenuDelegate for StatusDelegate {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            let Some(mtm) = MainThreadMarker::new() else { return };
            menu.removeAllItems();
            let Ok(mut handler) = self.ivars().handler.try_borrow_mut() else {
                return;
            };
            let items = handler.menu();
            drop(handler);
            for item in items {
                match item {
                    MenuItem::Separator => {
                        menu.addItem(&NSMenuItem::separatorItem(mtm));
                    }
                    MenuItem::Text(label) => {
                        let ns_label = NSString::from_str(&label);
                        let empty = NSString::from_str("");
                        let mi = unsafe {
                            NSMenuItem::initWithTitle_action_keyEquivalent(
                                NSMenuItem::alloc(mtm),
                                &ns_label,
                                None,
                                &empty,
                            )
                        };
                        mi.setEnabled(false);
                        menu.addItem(&mi);
                    }
                    MenuItem::Command { id, label, checked } => {
                        let ns_label = NSString::from_str(&label);
                        let empty = NSString::from_str("");
                        let mi = unsafe {
                            NSMenuItem::initWithTitle_action_keyEquivalent(
                                NSMenuItem::alloc(mtm),
                                &ns_label,
                                Some(sel!(handleMenuItem:)),
                                &empty,
                            )
                        };
                        mi.setTag(id as isize);
                        mi.setState(if checked {
                            NSControlStateValueOn
                        } else {
                            NSControlStateValueOff
                        });
                        unsafe { mi.setTarget(Some(self)) };
                        menu.addItem(&mi);
                    }
                }
            }
        }
    }

    impl StatusDelegate {
        #[unsafe(method(handleMenuItem:))]
        fn handle_menu_item(&self, sender: &NSMenuItem) {
            let id = sender.tag() as u16;
            Shell.post(Input::Command(id));
            self.drain_events();
        }

        #[unsafe(method(onTick:))]
        fn on_tick(&self, _timer: &NSTimer) {
            let now = Instant::now();
            if now.duration_since(*self.ivars().last_app_check.borrow()) >= APP_POLL_INTERVAL {
                *self.ivars().last_app_check.borrow_mut() = now;
                let current = foreground::current_app_and_url();
                if *self.ivars().last_app.borrow() != current {
                    *self.ivars().last_app.borrow_mut() = current.clone();
                    Shell.post(Input::AppChanged(current.0, current.1));
                }
            }

            let timer_fired = {
                let mut due = queue().timer_due.lock().unwrap_or_else(PoisonError::into_inner);
                if due.is_some_and(|at| now >= at) {
                    *due = None;
                    true
                } else {
                    false
                }
            };
            if timer_fired {
                Shell.post(Input::Timer);
            }

            if let Some(tip) =
                queue().tooltip.lock().unwrap_or_else(PoisonError::into_inner).take()
                && let Some(mtm) = MainThreadMarker::new()
                && let Some(button) = self.ivars().status_item.button(mtm)
            {
                button.setToolTip(Some(&NSString::from_str(&tip)));
            }

            self.drain_events();

            if *queue().quitting.lock().unwrap_or_else(PoisonError::into_inner)
                && let Some(mtm) = MainThreadMarker::new()
            {
                let app = NSApplication::sharedApplication(mtm);
                app.terminate(None);
            }
        }
    }
);

impl StatusDelegate {
    fn new(
        mtm: MainThreadMarker,
        handler: Box<dyn Handler>,
        status_item: Retained<NSStatusItem>,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DelegateIvars {
            handler: RefCell::new(handler),
            status_item,
            last_app: RefCell::new((None, None)),
            last_app_check: RefCell::new(Instant::now() - APP_POLL_INTERVAL),
        });
        unsafe { objc2::msg_send![super(this), init] }
    }

    fn drain_events(&self) {
        let Ok(mut handler) = self.ivars().handler.try_borrow_mut() else {
            return;
        };
        loop {
            let next = queue().events.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
            let Some(input) = next else { break };
            handler.handle(input, Shell);
        }
    }
}

/// Shows the macOS menu bar icon and runs the Cocoa event loop until Quit.
pub fn run<H: Handler + 'static>(
    tooltip: &str,
    make_handler: impl FnOnce(Shell) -> H,
) -> io::Result<()> {
    let mtm = MainThreadMarker::new()
        .ok_or_else(|| io::Error::other("macOS shell must run on the main thread"))?;
    start_ipc_listener();

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let status_bar = NSStatusBar::systemStatusBar();
    let status_item = status_bar.statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = status_item.button(mtm) {
        let symbol = NSString::from_str("wifi");
        if let Some(img) =
            NSImage::imageWithSystemSymbolName_accessibilityDescription(&symbol, None)
        {
            img.setTemplate(true);
            button.setImage(Some(&img));
        } else {
            button.setTitle(&NSString::from_str("Wi-Fi"));
        }
        button.setToolTip(Some(&NSString::from_str(tooltip)));
    }

    let handler = Box::new(make_handler(Shell));
    let delegate = StatusDelegate::new(mtm, handler, status_item.clone());

    let menu = NSMenu::new(mtm);
    menu.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*delegate)));
    status_item.setMenu(Some(&menu));

    let _timer = unsafe {
        NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
            TICK_INTERVAL_SECS,
            &delegate,
            sel!(onTick:),
            None,
            true,
        )
    };

    app.run();
    let _ = fs::remove_file(ipc_socket_path());
    Ok(())
}

fn ipc_socket_path() -> PathBuf {
    system::data_folder().join("agent.sock")
}

fn start_ipc_listener() {
    let path = ipc_socket_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::remove_file(&path);
    let Ok(listener) = UnixListener::bind(&path) else {
        return;
    };
    let _ = thread::Builder::new().name("ipc".into()).spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = String::new();
            let _ = stream.read_to_string(&mut buf);
            match buf.trim() {
                "saved" => Shell.post(Input::SettingsSaved),
                "open" => Shell.post(Input::OpenSettings),
                _ => {}
            }
        }
    });
}

fn send_ipc(msg: &str) {
    if let Ok(mut stream) = UnixStream::connect(ipc_socket_path()) {
        let _ = stream.write_all(msg.as_bytes());
    }
}

/// Returns false if the background program is already running.
pub fn claim_single_instance() -> bool {
    claim_lock("agent.lock")
}

/// Returns false, and brings the existing settings window forward, if already open.
pub fn claim_settings_window() -> bool {
    if !claim_lock("settings.lock") {
        let script = "tell application \"System Events\" to set frontmost of (first process whose name contains \"wifi-switcheroo\") to true";
        let _ = Command::new("osascript").args(["-e", script]).spawn();
        return false;
    }
    if let Some(mtm) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    }
    true
}

fn claim_lock(name: &str) -> bool {
    let dir = system::data_folder();
    if fs::create_dir_all(&dir).is_err() {
        return true;
    }
    let path = dir.join(name);
    let Ok(file) =
        OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path)
    else {
        return true;
    };
    let ok = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 };
    if ok {
        // Deliberately leaked so the OS releases the lock automatically on process exit.
        std::mem::forget(file);
    }
    ok
}

pub fn tell_settings_saved() {
    send_ipc("saved");
}

pub fn ask_to_open_settings() {
    send_ipc("open");
}

fn escape_applescript(input: &str) -> String {
    input.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', " ")
}
