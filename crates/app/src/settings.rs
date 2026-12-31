//! The settings window. Every change is saved and applied right away.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, Bounds, Context, Div, ElementId, FocusHandle, FontWeight, KeyBinding, KeyDownEvent,
    PathPromptOptions, Pixels, QuitMode, RenderImage, Role, SharedString, Size, Stateful,
    TitlebarOptions, Toggled, Window, WindowBounds, WindowOptions, actions, anchored, deferred,
    div, img, point, prelude::*, px, size,
};
use switcheroo_core::proxy::HOTSPOT_ADDRESS;
use switcheroo_core::{
    Appearance, Config, MAX_CHECK_SECONDS, MIN_CHECK_SECONDS, QrCode, RecentApps, Rule,
    is_browser_path,
};
use switcheroo_platform::apps::{AppEntry, DiscoveredApps};
use switcheroo_platform::icons::AppIcon;
use switcheroo_platform::net;
use switcheroo_platform::wifi::Wifi;
use switcheroo_platform::{WifiError, apps, icons, shell, system};

use crate::theme::{Theme, load_font};

mod client;
mod routes;

actions!(settings, [FocusNext, FocusPrevious, CloseMenu]);

const INTERVALS: [(u64, &str); 4] = [(15, "15 s"), (30, "30 s"), (60, "1 min"), (300, "5 min")];

/// Fit the settings window comfortably inside the primary display's usable work area,
/// reserving room for the Windows titlebar/frame (which GPUI expands outward from client bounds)
/// and taskbar across different screen sizes and DPI scales.
fn fitted_window_bounds(
    preferred_w: f32,
    preferred_h: f32,
    min_w: f32,
    min_h: f32,
    cx: &App,
) -> (Bounds<Pixels>, Size<Pixels>) {
    let Some(display) = cx.primary_display() else {
        let w = preferred_w.max(min_w);
        let h = preferred_h.max(min_h);
        return (Bounds::centered(None, size(px(w), px(h)), cx), size(px(min_w), px(min_h)));
    };
    let visible = display.visible_bounds();
    let vw = f32::from(visible.size.width);
    let vh = f32::from(visible.size.height);
    let max_w = (vw - 48.).min(vw * 0.88).max(360.);
    let max_h = (vh - 96.).min(vh * 0.84).max(280.);
    let eff_min_w = min_w.min(max_w);
    let eff_min_h = min_h.min(max_h);
    let w = preferred_w.clamp(eff_min_w, max_w);
    let h = preferred_h.clamp(eff_min_h, max_h);
    let x = f32::from(visible.origin.x) + ((vw - w) * 0.5).max(16.);
    let y = f32::from(visible.origin.y) + ((vh - h) * 0.5).max(40.);
    (Bounds::new(point(px(x), px(y)), size(px(w), px(h))), size(px(eff_min_w), px(eff_min_h)))
}

pub fn run() {
    if !shell::claim_settings_window() {
        return;
    }
    gpui_platform::application().with_quit_mode(QuitMode::LastWindowClosed).run(|cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("tab", FocusNext, None),
            KeyBinding::new("shift-tab", FocusPrevious, None),
            KeyBinding::new("escape", CloseMenu, None),
        ]);
        let (bounds, min_size) = fitted_window_bounds(660., 600., 500., 380., cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(min_size),
            titlebar: Some(TitlebarOptions {
                title: Some(shell::SETTINGS_TITLE.into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let opened = cx.open_window(options, |window, cx| {
            cx.new(|cx| {
                cx.observe_window_appearance(window, |_, _, cx| cx.notify()).detach();
                // The tray menu can change settings too, so read them again on return.
                cx.observe_window_activation(window, |this: &mut Settings, window, cx| {
                    if window.is_window_active() {
                        this.reload();
                        this.request_rule_icons(cx);
                        this.probe_proxy(0, cx);
                        cx.notify();
                    }
                })
                .detach();
                // Without focus on the page, Tab and Escape would go nowhere.
                let focus = cx.focus_handle();
                let search_focus = cx.focus_handle();
                let interval_focus = cx.focus_handle();
                let url_focus = cx.focus_handle();
                cx.on_blur(&interval_focus, window, |this: &mut Settings, _window, cx| {
                    this.commit_interval(cx);
                })
                .detach();
                cx.on_blur(&url_focus, window, |this: &mut Settings, _window, cx| {
                    this.commit_url_edit(cx);
                })
                .detach();
                let edit_focus = cx.focus_handle();
                cx.on_blur(&edit_focus, window, |this: &mut Settings, _window, cx| {
                    this.commit_edit(cx);
                })
                .detach();
                let test_focus = cx.focus_handle();
                window.focus(&focus, cx);
                let mut settings = Settings::new(
                    load_font(cx),
                    focus,
                    search_focus,
                    interval_focus,
                    url_focus,
                    edit_focus,
                    test_focus,
                );
                settings.request_rule_icons(cx);
                settings.refresh_apps(cx);
                settings.probe_proxy(0, cx);
                settings
            })
        });
        cx.spawn(async move |cx| {
            let opened = opened.await;
            cx.update(|cx| match opened {
                Ok(_) => cx.activate(true),
                Err(error) => {
                    eprintln!("could not open the settings window: {error}");
                    cx.quit();
                }
            });
        })
        .detach();
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Apps,
    Proxy,
    Client,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ProxyHealth {
    Off,
    Checking,
    Running,
    PortInUse,
    Stopped,
}

#[derive(Clone)]
pub(super) struct AdapterRow {
    pub id: String,
    pub label: String,
    pub description: String,
    pub network: Option<String>,
    pub address: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Apps,
    BrowserApps,
    Network { rule: usize, slot: usize },
    AddFallback(usize),
    ProxyNetwork(routes::Choice),
    ClientHotspots,
}

struct Settings {
    font: SharedString,
    focus: FocusHandle,
    search_focus: FocusHandle,
    interval_focus: FocusHandle,
    url_focus: FocusHandle,
    edit_focus: FocusHandle,
    test_focus: FocusHandle,
    config_file: PathBuf,
    recent_file: PathBuf,
    config: Config,
    tab: Tab,
    proxy_health: ProxyHealth,
    hotspot_active: bool,
    firewall_state: system::FirewallState,
    /// Display names, in the same order as the rules.
    names: Vec<SharedString>,
    networks: Vec<String>,
    connected: Option<String>,
    /// The networks of all adapters. Scales dynamically with any number of Wi-Fi adapters.
    live: Vec<String>,
    adapters: usize,
    adapter_list: Vec<AdapterRow>,
    discovered: DiscoveredApps,
    apps_loaded: bool,
    icons: HashMap<String, Option<Arc<RenderImage>>>,
    icons_pending: HashSet<String>,
    app_query: String,
    interval_input: String,
    /// True right after clicking the interval input so the first typed digit replaces it cleanly.
    interval_fresh: bool,
    /// Currently edited `(rule_index, draft_url)` for a browser rule.
    url_edit: Option<(usize, String)>,
    /// True when `url_edit` is on a brand-new website rule so `Escape` cleanly removes it.
    url_edit_is_new: bool,
    /// The open text box of the routing proxy.
    edit: Option<routes::Edit>,
    /// Live destination typed into the inline route tester.
    test_input: String,
    /// Cached QR code bitmap for the hotspot setup URL.
    qr_cache: Option<(String, Arc<RenderImage>)>,
    /// Feedback banner for Paste/Copy TOML actions `(is_ok, message)`.
    toml_notice: Option<(bool, SharedString)>,
    /// Feedback banner for Hotspot Client tab actions `(is_ok, message)`.
    client_notice: Option<(bool, SharedString)>,
    /// Reachability of the active hotspot host proxy when this PC is on a paired hotspot.
    client_proxy_reachable: Option<bool>,
    /// The button that copied something last.
    copied: Option<String>,
    /// Lightweight live audit log viewer state (0% overhead while closed).
    audit_viewer_open: bool,
    audit_viewer_paused: bool,
    audit_filter: routes::AuditFilter,
    audit_entries: Vec<switcheroo_core::AuditRecord>,
    audit_sig: (u64, u128),
    audit_poll_gen: u64,
    starts_with_system: bool,
    menu: Option<Menu>,
    problem: Option<SharedString>,
}

impl Settings {
    fn new(
        font: SharedString,
        focus: FocusHandle,
        search_focus: FocusHandle,
        interval_focus: FocusHandle,
        url_focus: FocusHandle,
        edit_focus: FocusHandle,
        test_focus: FocusHandle,
    ) -> Self {
        let mut settings = Self {
            font,
            focus,
            search_focus,
            interval_focus,
            url_focus,
            edit_focus,
            test_focus,
            config_file: system::config_file(),
            recent_file: system::recent_apps_file(),
            config: Config::default(),
            tab: Tab::Apps,
            proxy_health: ProxyHealth::Off,
            hotspot_active: false,
            firewall_state: system::FirewallState::Unknown,
            names: Vec::new(),
            networks: Vec::new(),
            connected: None,
            live: Vec::new(),
            adapters: 0,
            adapter_list: Vec::new(),
            discovered: DiscoveredApps::default(),
            apps_loaded: false,
            icons: HashMap::new(),
            icons_pending: HashSet::new(),
            app_query: String::new(),
            interval_input: Config::default().check_every_seconds.to_string(),
            interval_fresh: false,
            url_edit: None,
            url_edit_is_new: false,
            edit: None,
            test_input: String::new(),
            qr_cache: None,
            toml_notice: None,
            client_notice: None,
            client_proxy_reachable: None,
            copied: None,
            audit_viewer_open: false,
            audit_viewer_paused: false,
            audit_filter: routes::AuditFilter::All,
            audit_entries: Vec::new(),
            audit_sig: (0, 0),
            audit_poll_gen: 0,
            starts_with_system: false,
            menu: None,
            problem: None,
        };
        settings.reload();
        if settings.config.proxy.enabled {
            settings.tab = Tab::Proxy;
        } else if settings.config.client.enabled {
            settings.tab = Tab::Client;
        }
        settings
    }

    fn is_live_network(&self, name: &str) -> bool {
        self.live.iter().any(|live| live == name) || self.connected.as_deref() == Some(name)
    }

    fn update_qr(&mut self) {
        let url = format!("http://{HOTSPOT_ADDRESS}:{}", self.config.proxy.listen.port());
        if self.qr_cache.as_ref().is_some_and(|(cached, _)| cached == &url) {
            return;
        }
        self.qr_cache = QrCode::encode(&url).and_then(|qr| {
            let (width, height, rgba) = qr.to_rgba(4);
            let buffer = image::RgbaImage::from_raw(width, height, rgba)?;
            Some((url, Arc::new(RenderImage::new([image::Frame::new(buffer)]))))
        });
    }

    pub(super) fn probe_proxy(&mut self, delay_ms: u64, cx: &mut Context<Self>) {
        let proxy_enabled = self.config.proxy.enabled;
        let port = self.config.proxy.listen.port();
        let shared = self.config.proxy.is_shared();
        let client_target = self.config.client.matching(&self.live).map(|rule| rule.proxy.clone());

        if !proxy_enabled {
            self.proxy_health = ProxyHealth::Off;
            self.hotspot_active = false;
            self.firewall_state = system::FirewallState::Unknown;
        } else {
            self.proxy_health = ProxyHealth::Checking;
        }
        self.client_proxy_reachable = None;
        if !proxy_enabled && client_target.is_none() {
            return;
        }
        let expected_client = client_target.clone();
        let job = cx.background_spawn(async move {
            if delay_ms > 0 {
                std::thread::sleep(Duration::from_millis(delay_ms));
            }
            let health = if proxy_enabled { check_local_proxy(port) } else { ProxyHealth::Off };
            let hotspot = if proxy_enabled && shared { net::hotspot_active() } else { false };
            let firewall = if proxy_enabled && shared {
                system::firewall_state()
            } else {
                system::FirewallState::Unknown
            };
            let client_ok = client_target.as_deref().map(check_remote_proxy);
            (health, hotspot, firewall, client_ok)
        });
        cx.spawn(async move |this, cx| {
            let (health, hotspot, firewall, client_ok) = job.await;
            let _ = this.update(cx, |this, cx| {
                let mut changed = false;
                if proxy_enabled
                    && this.config.proxy.enabled
                    && this.config.proxy.listen.port() == port
                {
                    this.proxy_health = health;
                    this.hotspot_active = hotspot;
                    this.firewall_state = firewall;
                    changed = true;
                }
                let current_target =
                    this.config.client.matching(&this.live).map(|rule| rule.proxy.clone());
                if expected_client.is_some() && current_target == expected_client {
                    this.client_proxy_reachable = client_ok;
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn allow_firewall(&mut self, cx: &mut Context<Self>) {
        self.problem = None;
        let cidrs: Vec<String> =
            self.config.proxy.clients.iter().map(ToString::to_string).collect();
        match system::allow_in_firewall(&cidrs) {
            Ok(()) => {
                self.firewall_state = system::FirewallState::Unknown;
                self.probe_proxy(1500, cx);
            }
            Err(error) => {
                self.problem = Some(format!("{error}.").into());
            }
        }
        cx.notify();
    }

    pub(super) fn remove_firewall(&mut self, cx: &mut Context<Self>) {
        self.problem = None;
        match system::remove_from_firewall() {
            Ok(()) => {
                self.firewall_state = system::FirewallState::Unknown;
                self.probe_proxy(1500, cx);
            }
            Err(error) => {
                self.problem = Some(format!("{error}.").into());
            }
        }
        cx.notify();
    }

    fn reload(&mut self) {
        self.problem = None;
        match Config::load(&self.config_file) {
            Ok(config) => self.config = config,
            Err(_) => {
                self.problem =
                    Some("The settings file could not be read. A change here replaces it.".into());
            }
        }
        if let Err(error) = self.load_networks() {
            self.problem = Some(match error {
                WifiError::LocationDenied => {
                    "Turn on location access in Windows, so the app can see Wi-Fi networks.".into()
                }
                error => format!("Could not list Wi-Fi networks: {error}.").into(),
            });
        }
        self.interval_input = self.config.check_every_seconds.to_string();
        self.interval_fresh = false;
        self.url_edit = None;
        self.url_edit_is_new = false;
        self.edit = None;
        self.starts_with_system = system::starts_with_system();
        self.update_names();
        self.update_qr();
    }

    fn refresh_apps(&mut self, cx: &mut Context<Self>) {
        let recent_file = self.recent_file.clone();
        let job = cx.background_spawn(async move {
            let recents: Vec<PathBuf> = RecentApps::load(&recent_file)
                .map(|r| r.entries.into_iter().map(|e| PathBuf::from(e.path)).collect())
                .unwrap_or_default();
            apps::discover_apps(&recents)
        });
        cx.spawn(async move |this, cx| {
            let discovered = job.await;
            let _ = this.update(cx, |this, cx| {
                let paths: Vec<PathBuf> = discovered
                    .open
                    .iter()
                    .chain(discovered.frequent.iter())
                    .chain(discovered.installed.iter())
                    .map(|e| e.path.clone())
                    .collect();
                this.discovered = discovered;
                this.apps_loaded = true;
                this.request_icons(paths, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn request_rule_icons(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self.config.rules.iter().map(|r| PathBuf::from(&r.app)).collect();
        self.request_icons(paths, cx);
    }

    fn request_icons(&mut self, paths: impl IntoIterator<Item = PathBuf>, cx: &mut Context<Self>) {
        let mut batch = Vec::new();
        for path in paths {
            let key = icon_cache_key(&path);
            if !self.icons.contains_key(&key) && self.icons_pending.insert(key) {
                batch.push(path);
            }
        }
        if batch.is_empty() {
            return;
        }
        let job = cx.background_spawn(async move { icons::app_icons(&batch) });
        cx.spawn(async move |this, cx| {
            let extracted = job.await;
            let _ = this.update(cx, |this, cx| {
                for (path, icon) in extracted {
                    let key = icon_cache_key(&path);
                    this.icons_pending.remove(&key);
                    this.icons.insert(key, icon.and_then(to_render_image));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn app_icon_box(
        &self,
        path: &Path,
        name: &str,
        compact: bool,
        muted: bool,
        theme: Theme,
    ) -> Div {
        let (box_px, icon_px, radius_px) = if compact { (26., 18., 4.) } else { (32., 20., 5.) };
        let initial: String = name
            .chars()
            .find(|c| c.is_alphanumeric())
            .map(|c| c.to_ascii_uppercase().to_string())
            .unwrap_or_else(|| "A".to_owned());
        let icon_img = self.icons.get(&icon_cache_key(path)).and_then(|entry| entry.clone());
        let container = div()
            .size(px(box_px))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(radius_px))
            .border_1()
            .border_color(if muted { theme.divider } else { theme.border })
            .bg(theme.subtle);
        if let Some(render_img) = icon_img {
            container.child(img(render_img).size(px(icon_px)).when(muted, |el| el.opacity(0.45)))
        } else {
            container
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .when(muted, |d| d.text_color(theme.muted))
                .child(initial)
        }
    }

    fn load_networks(&mut self) -> Result<(), WifiError> {
        let wifi = Wifi::open()?;
        self.networks = wifi.profiles()?;
        self.networks.sort_by_key(|name| name.to_lowercase());
        self.connected = wifi.current()?.map(|connection| connection.profile);
        let infos = wifi.adapter_info()?;
        let ip_adapters = net::adapters().unwrap_or_default();
        self.adapters = infos.len();
        self.adapter_list = infos
            .iter()
            .enumerate()
            .map(|(i, info)| {
                let matched = ip_adapters.iter().find(|a| a.id == info.id);
                let label = matched
                    .map(|a| a.name.clone())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| format!("Wi-Fi {}", i + 1));
                let address =
                    matched.filter(|a| !a.address.is_link_local()).map(|a| a.address.to_string());
                AdapterRow {
                    id: info.id.clone(),
                    label,
                    description: info.description.clone(),
                    network: info.connection.as_ref().map(|c| c.profile.clone()),
                    address,
                }
            })
            .collect();
        self.live = infos.into_iter().filter_map(|info| Some(info.connection?.profile)).collect();
        self.live.dedup();
        Ok(())
    }

    pub(super) fn connect_adapter(
        &mut self,
        index: usize,
        profile: String,
        cx: &mut Context<Self>,
    ) {
        let Some(adapter) = self.adapter_list.get(index) else { return };
        let id = adapter.id.clone();
        self.menu = None;
        self.problem = None;
        let job = cx.background_spawn(async move {
            let wifi = Wifi::open()?;
            wifi.connect_on(&id, &profile)?;
            std::thread::sleep(Duration::from_millis(1200));
            Ok::<(), WifiError>(())
        });
        cx.spawn(async move |this, cx| {
            let outcome = job.await;
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = outcome {
                    this.problem = Some(format!("Could not connect adapter: {error}.").into());
                } else {
                    let _ = this.load_networks();
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn update_names(&mut self) {
        let name = |rule: &Rule| apps::app_name(Path::new(&rule.app)).into();
        self.names = self.config.rules.iter().map(name).collect();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        self.app_query.clear();
        self.interval_input = self.config.check_every_seconds.to_string();
        self.interval_fresh = false;
        self.problem = match self.config.save(&self.config_file) {
            Ok(()) => {
                shell::tell_settings_saved();
                None
            }
            Err(error) => Some(format!("Could not save the settings: {error}").into()),
        };
        self.update_names();
        self.update_qr();
        self.probe_proxy(220, cx);
        cx.notify();
    }

    fn toggle_menu(&mut self, menu: Menu, window: &mut Window, cx: &mut Context<Self>) {
        if self.url_edit.is_some() {
            self.commit_url_edit(cx);
        }
        self.menu = if self.menu == Some(menu) { None } else { Some(menu) };
        if self.menu == Some(Menu::Apps) {
            self.app_query.clear();
            self.refresh_apps(cx);
            window.focus(&self.search_focus, cx);
        } else if self.menu == Some(Menu::BrowserApps) {
            self.refresh_apps(cx);
            window.focus(&self.focus, cx);
        } else {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn commit_interval(&mut self, cx: &mut Context<Self>) {
        self.interval_fresh = false;
        let Ok(parsed) = self.interval_input.trim().parse::<u64>() else {
            self.interval_input = self.config.check_every_seconds.to_string();
            cx.notify();
            return;
        };
        let clamped = parsed.clamp(MIN_CHECK_SECONDS, MAX_CHECK_SECONDS);
        self.interval_input = clamped.to_string();
        if clamped != self.config.check_every_seconds {
            self.config.check_every_seconds = clamped;
            self.save(cx);
        } else {
            cx.notify();
        }
    }

    fn handle_interval_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.control
            || event.keystroke.modifiers.alt
            || event.keystroke.modifiers.platform
        {
            return;
        }
        match event.keystroke.key.as_str() {
            "enter" => {
                cx.stop_propagation();
                self.commit_interval(cx);
                window.focus(&self.focus, cx);
            }
            "escape" => {
                cx.stop_propagation();
                self.interval_input = self.config.check_every_seconds.to_string();
                self.interval_fresh = false;
                window.focus(&self.focus, cx);
                cx.notify();
            }
            "backspace" => {
                cx.stop_propagation();
                if self.interval_fresh {
                    self.interval_input.clear();
                    self.interval_fresh = false;
                } else {
                    self.interval_input.pop();
                }
                cx.notify();
            }
            _ => {
                if let Some(ch) = &event.keystroke.key_char {
                    let digits: String = ch.chars().filter(|c| c.is_ascii_digit()).collect();
                    if !digits.is_empty() {
                        cx.stop_propagation();
                        if self.interval_fresh {
                            self.interval_input.clear();
                            self.interval_fresh = false;
                        }
                        for digit in digits.chars() {
                            if self.interval_input.len() < 5 {
                                self.interval_input.push(digit);
                            }
                        }
                        cx.notify();
                    }
                }
            }
        }
    }

    fn handle_search_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.alt || event.keystroke.modifiers.platform {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                if !self.app_query.is_empty() {
                    self.app_query.clear();
                } else {
                    self.menu = None;
                    window.focus(&self.focus, cx);
                }
                cx.notify();
            }
            "backspace" => {
                cx.stop_propagation();
                if event.keystroke.modifiers.control {
                    self.app_query.clear();
                } else {
                    self.app_query.pop();
                }
                cx.notify();
            }
            "enter" => {
                cx.stop_propagation();
                if let Some(entry) = self.first_matching_unadded_app() {
                    let path = entry.path.clone();
                    self.add_app(&path, Some(window), cx);
                    if self.url_edit.is_none() {
                        window.focus(&self.focus, cx);
                    }
                }
            }
            "v" if event.keystroke.modifiers.control => {
                cx.stop_propagation();
                if let Some(item) = cx.read_from_clipboard()
                    && let Some(text) = item.text()
                {
                    let cleaned: String = text.trim().chars().filter(|c| !c.is_control()).collect();
                    if !cleaned.is_empty() {
                        self.app_query.push_str(&cleaned);
                        cx.notify();
                    }
                }
            }
            _ if !event.keystroke.modifiers.control => {
                if let Some(ch) = &event.keystroke.key_char
                    && !ch.is_empty()
                    && !ch.chars().any(|c| c.is_control())
                {
                    cx.stop_propagation();
                    self.app_query.push_str(ch);
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    fn matches_query(&self, entry: &AppEntry) -> bool {
        let query = self.app_query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        entry.name.to_lowercase().contains(&query)
            || entry
                .path
                .file_name()
                .is_some_and(|f| f.to_string_lossy().to_lowercase().contains(&query))
            || entry.path.to_string_lossy().to_lowercase().contains(&query)
    }

    fn first_matching_unadded_app(&self) -> Option<&AppEntry> {
        self.discovered
            .open
            .iter()
            .chain(self.discovered.frequent.iter())
            .chain(self.discovered.installed.iter())
            .find(|entry| {
                let path_str = entry.path.to_string_lossy();
                self.matches_query(entry)
                    && (is_browser_path(&path_str) || !self.config.has_generic_rule(&path_str))
            })
    }

    fn start_url_edit(
        &mut self,
        index: usize,
        is_new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.url_edit.is_some() {
            self.commit_url_edit(cx);
        }
        let existing = self.config.rules.get(index).and_then(|r| r.url.clone()).unwrap_or_default();
        self.url_edit = Some((index, existing));
        self.url_edit_is_new = is_new;
        window.focus(&self.url_focus, cx);
        cx.notify();
    }

    fn commit_url_edit(&mut self, cx: &mut Context<Self>) {
        let Some((index, draft)) = self.url_edit.take() else { return };
        self.url_edit_is_new = false;
        let cleaned = draft.trim();
        let next_url = (!cleaned.is_empty()).then(|| cleaned.to_owned());
        if let Some(rule) = self.config.rules.get_mut(index)
            && rule.url != next_url
        {
            rule.url = next_url;
            self.save(cx);
            return;
        }
        cx.notify();
    }

    fn handle_url_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.alt || event.keystroke.modifiers.platform {
            return;
        }
        match event.keystroke.key.as_str() {
            "enter" => {
                cx.stop_propagation();
                self.commit_url_edit(cx);
                window.focus(&self.focus, cx);
            }
            "escape" => {
                cx.stop_propagation();
                let cancelled = self.url_edit.take();
                let is_new = std::mem::take(&mut self.url_edit_is_new);
                if is_new
                    && let Some((index, _)) = cancelled
                    && index < self.config.rules.len()
                    && self.config.rules[index].url.is_none()
                {
                    self.config.rules.remove(index);
                    self.save(cx);
                }
                window.focus(&self.focus, cx);
                cx.notify();
            }
            "backspace" => {
                cx.stop_propagation();
                if let Some((_, draft)) = &mut self.url_edit {
                    if event.keystroke.modifiers.control {
                        draft.clear();
                    } else {
                        draft.pop();
                    }
                    cx.notify();
                }
            }
            "v" if event.keystroke.modifiers.control => {
                cx.stop_propagation();
                if let Some(item) = cx.read_from_clipboard()
                    && let Some(text) = item.text()
                    && let Some((_, draft)) = &mut self.url_edit
                {
                    let cleaned: String = text
                        .trim()
                        .chars()
                        .filter(|c| !c.is_control() && !c.is_whitespace())
                        .collect();
                    if !cleaned.is_empty() {
                        draft.push_str(&cleaned);
                        cx.notify();
                    }
                }
            }
            _ if !event.keystroke.modifiers.control => {
                if let Some(ch) = &event.keystroke.key_char
                    && !ch.is_empty()
                    && !ch.chars().any(|c| c.is_control() || c.is_whitespace())
                    && let Some((_, draft)) = &mut self.url_edit
                {
                    cx.stop_propagation();
                    draft.push_str(ch);
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    fn add_browser_url_rule(
        &mut self,
        source_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.url_edit.is_some() {
            self.commit_url_edit(cx);
        }
        let Some(existing) = self.config.rules.get(source_index).cloned() else { return };
        let network = self
            .networks
            .iter()
            .find(|n| **n != existing.network)
            .cloned()
            .unwrap_or(existing.network);
        let insert_at = source_index + 1;
        self.config.rules.insert(
            insert_at,
            Rule { app: existing.app, network, fallbacks: Vec::new(), url: None },
        );
        self.save(cx);
        self.start_url_edit(insert_at, true, window, cx);
    }

    fn add_app(&mut self, path: &Path, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.add_app_inner(path, false, window, cx);
    }

    fn add_website_rule(
        &mut self,
        path: &Path,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.add_app_inner(path, true, window, cx);
    }

    fn add_app_inner(
        &mut self,
        path: &Path,
        prompt_url: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.url_edit.is_some() {
            self.commit_url_edit(cx);
        }
        self.menu = None;
        let app = path.to_string_lossy().into_owned();
        let browser = is_browser_path(&app);
        let already_has_generic = self.config.has_generic_rule(&app);
        let expected_ext = if cfg!(target_os = "macos") { "app" } else { "exe" };
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case(expected_ext)) {
            self.problem = Some(
                if cfg!(target_os = "macos") {
                    "Choose an application bundle that ends in .app."
                } else {
                    "Choose a program file that ends in .exe."
                }
                .into(),
            );
        } else if !browser && already_has_generic {
            self.problem = Some(format!("{} already has a rule.", apps::app_name(path)).into());
        } else if let Some(network) = self.connected.clone().or(self.networks.first().cloned()) {
            let new_index = self.config.rules.len();
            self.config.rules.push(Rule { app, network, fallbacks: Vec::new(), url: None });
            self.request_icons([path.to_path_buf()], cx);
            self.save(cx);
            if browser
                && (prompt_url || already_has_generic)
                && let Some(window) = window
            {
                self.start_url_edit(new_index, true, window, cx);
            }
            return;
        } else {
            self.problem = Some(
                if cfg!(target_os = "macos") {
                    "Connect to a Wi-Fi network first, so macOS saves it."
                } else {
                    "Connect to a Wi-Fi network first, so Windows saves it."
                }
                .into(),
            );
        }
        cx.notify();
    }

    fn browse(&mut self, prompt_url: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        cx.notify();
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: cfg!(target_os = "macos"),
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.first()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.add_app_inner(path, prompt_url, Some(window), cx);
                });
            }
        })
        .detach();
    }

    fn app_picker_row(
        &self,
        id: (&'static str, usize),
        entry: &AppEntry,
        is_open: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let path = entry.path.clone();
        let path_str = path.to_string_lossy();
        let browser = is_browser_path(&path_str);
        let added = self.config.has_generic_rule(&path_str);
        let blocked = added && !browser;
        let exe_name =
            entry.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        div()
            .id(id)
            .role(Role::MenuItem)
            .tab_index(0)
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_2()
            .py(px(6.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(move |style| style.bg(theme.hover))
            .focus_visible(move |style| style.bg(theme.hover))
            .child(self.app_icon_box(&entry.path, &entry.name, true, blocked, theme))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .when(blocked, |d| d.text_color(theme.muted))
                            .child(entry.name.clone()),
                    )
                    .child(div().truncate().text_xs().text_color(theme.muted).child(exe_name)),
            )
            .when(blocked, |item| {
                item.child(badge("Added", theme.subtle, theme.divider, theme.muted))
            })
            .when(added && browser, |item| {
                item.child(badge("+ URL rule", theme.subtle, theme.border, theme.text))
            })
            .when(!added && browser, |item| {
                item.child(badge("URL rules", theme.subtle, theme.divider, theme.muted))
            })
            .when(!added && is_open, |item| {
                item.child(badge("Open", theme.success_bg, theme.success, theme.success))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if !blocked {
                    this.add_app(&path, Some(window), cx);
                    if this.url_edit.is_none() {
                        window.focus(&this.focus, cx);
                    }
                }
            }))
    }

    fn app_menu(
        &self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let open_rows: Vec<_> = self
            .discovered
            .open
            .iter()
            .enumerate()
            .filter(|(_, e)| self.matches_query(e))
            .map(|(i, e)| self.app_picker_row(("app-open", i), e, true, theme, cx))
            .collect();
        let frequent_rows: Vec<_> = self
            .discovered
            .frequent
            .iter()
            .enumerate()
            .filter(|(_, e)| self.matches_query(e))
            .map(|(i, e)| self.app_picker_row(("app-freq", i), e, false, theme, cx))
            .collect();
        let installed_rows: Vec<_> = self
            .discovered
            .installed
            .iter()
            .enumerate()
            .filter(|(_, e)| self.matches_query(e))
            .map(|(i, e)| self.app_picker_row(("app-inst", i), e, false, theme, cx))
            .collect();
        let total = open_rows.len() + frequent_rows.len() + installed_rows.len();
        let search_focused = self.search_focus.is_focused(window);
        let query_empty = self.app_query.is_empty();

        popup(px(360.), theme)
            .child(
                div()
                    .id("app-search")
                    .track_focus(&self.search_focus)
                    .on_key_down(cx.listener(Self::handle_search_key))
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.search_focus, cx);
                    }))
                    .mx_1()
                    .mt_1()
                    .mb(px(6.))
                    .h(px(34.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(if search_focused { theme.accent } else { theme.border })
                    .bg(theme.subtle)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .when(query_empty, |d| {
                                d.text_color(theme.muted)
                                    .child("Search apps (WhatsApp, Zed, DBX, Terminal)...")
                            })
                            .when(!query_empty, |d| {
                                let shown = if search_focused {
                                    format!("{}|", self.app_query)
                                } else {
                                    self.app_query.clone()
                                };
                                d.text_color(theme.text).child(shown)
                            }),
                    )
                    .when(!query_empty, |bar| {
                        bar.child(
                            div()
                                .id("clear-search")
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(3.))
                                .border_1()
                                .border_color(theme.divider)
                                .bg(theme.card)
                                .text_xs()
                                .text_color(theme.muted)
                                .cursor_pointer()
                                .hover(move |s| s.text_color(theme.text))
                                .child("Clear")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.app_query.clear();
                                    window.focus(&this.search_focus, cx);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .id("app-suggestions")
                    .flex()
                    .flex_col()
                    .max_h(px(280.))
                    .overflow_y_scroll()
                    .when(!self.apps_loaded && total == 0, |list| {
                        list.child(
                            div()
                                .px_2()
                                .py_4()
                                .text_xs()
                                .text_color(theme.muted)
                                .child("Scanning open, frequent, and installed apps..."),
                        )
                    })
                    .when(self.apps_loaded && total == 0, |list| {
                        list.child(div().px_2().py_4().text_xs().text_color(theme.muted).child(
                            if query_empty {
                                if cfg!(target_os = "macos") {
                                    "No apps found. Use Browse below to pick any .app."
                                } else {
                                    "No apps found. Use Browse below to pick any .exe."
                                }
                            } else if cfg!(target_os = "macos") {
                                "No matching apps. Try another name or Browse for a .app."
                            } else {
                                "No matching apps. Try another name or Browse for a .exe."
                            },
                        ))
                    })
                    .when(!open_rows.is_empty(), |list| {
                        list.child(caption("OPEN NOW", theme)).children(open_rows)
                    })
                    .when(!frequent_rows.is_empty(), |list| {
                        list.child(caption("FREQUENT & RECENT", theme)).children(frequent_rows)
                    })
                    .when(!installed_rows.is_empty(), |list| {
                        list.child(caption("INSTALLED APPS", theme)).children(installed_rows)
                    }),
            )
            .child(div().my_1().h(px(1.)).bg(theme.divider))
            .child(
                menu_item("browse", theme)
                    .justify_between()
                    .font_weight(FontWeight::MEDIUM)
                    .child(if cfg!(target_os = "macos") {
                        "Browse for any .app..."
                    } else {
                        "Browse for any .exe..."
                    })
                    .when(total > 0, |item| {
                        item.child(
                            div().text_xs().text_color(theme.muted).child(format!("{total} apps")),
                        )
                    })
                    .on_click(cx.listener(|this, _, window, cx| this.browse(false, window, cx))),
            )
    }

    fn browser_menu(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut seen = HashSet::new();
        let mut browsers: Vec<(AppEntry, bool)> = Vec::new();
        for (entry, is_open) in self
            .discovered
            .open
            .iter()
            .map(|e| (e, true))
            .chain(self.discovered.frequent.iter().map(|e| (e, false)))
            .chain(self.discovered.installed.iter().map(|e| (e, false)))
        {
            if is_browser_path(&entry.path.to_string_lossy())
                && seen.insert(icon_cache_key(&entry.path))
            {
                browsers.push((entry.clone(), is_open));
            }
        }
        let rows: Vec<_> = browsers
            .into_iter()
            .enumerate()
            .map(|(i, (entry, is_open))| {
                let path = entry.path.clone();
                let exe_name = entry
                    .path
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_default();
                div()
                    .id(("browser-pick", i))
                    .role(Role::MenuItem)
                    .tab_index(0)
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(px(6.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(move |style| style.bg(theme.hover))
                    .focus_visible(move |style| style.bg(theme.hover))
                    .child(self.app_icon_box(&entry.path, &entry.name, true, false, theme))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div().truncate().font_weight(FontWeight::MEDIUM).child(entry.name),
                            )
                            .child(
                                div().truncate().text_xs().text_color(theme.muted).child(exe_name),
                            ),
                    )
                    .when(is_open, |item| {
                        item.child(badge("Open", theme.success_bg, theme.success, theme.success))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.add_website_rule(&path, Some(window), cx);
                    }))
            })
            .collect();
        let empty = rows.is_empty();
        popup(px(320.), theme)
            .child(caption("PICK BROWSER FOR WEBSITE RULE", theme))
            .child(
                div()
                    .px_2()
                    .pb_1()
                    .text_xs()
                    .text_color(theme.muted)
                    .child("Switch Wi-Fi when visiting a specific domain or URL."),
            )
            .child(
                div()
                    .id("browser-suggestions")
                    .flex()
                    .flex_col()
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .when(empty, |list| {
                        list.child(
                            div()
                                .px_2()
                                .py_3()
                                .text_xs()
                                .text_color(theme.muted)
                                .child(if self.apps_loaded {
                                    if cfg!(target_os = "macos") {
                                        "No browsers detected yet. Use Browse below to pick Safari.app, Google Chrome.app, Arc.app, etc."
                                    } else {
                                        "No browsers detected yet. Use Browse below to pick chrome.exe, msedge.exe, firefox.exe, etc."
                                    }
                                } else {
                                    "Scanning installed browsers..."
                                }),
                        )
                    })
                    .children(rows),
            )
            .child(div().my_1().h(px(1.)).bg(theme.divider))
            .child(
                menu_item("browse-browser", theme)
                    .font_weight(FontWeight::MEDIUM)
                    .child(if cfg!(target_os = "macos") {
                        "Browse for browser .app..."
                    } else {
                        "Browse for browser .exe..."
                    })
                    .on_click(cx.listener(|this, _, window, cx| this.browse(true, window, cx))),
            )
    }

    fn network_menu(
        &self,
        index: usize,
        slot: Option<usize>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let existing: Vec<String> =
            self.config.rules.get(index).map(Rule::networks).unwrap_or_default();
        let adding = slot.is_none();
        let items: Vec<_> = self
            .networks
            .iter()
            .filter(|network| !adding || !existing.iter().any(|e| e == *network))
            .enumerate()
            .map(|(i, network)| {
                let chosen = network.clone();
                let connected = self.is_live_network(network);
                let in_slot = existing.iter().position(|e| e == network);
                menu_item(("network", i), theme)
                    .child(div().flex_1().min_w_0().truncate().child(network.clone()))
                    .when(connected, |item| {
                        item.child(badge("Live", theme.success_bg, theme.success, theme.success))
                    })
                    .when(!adding && in_slot.is_some() && in_slot != slot, |item| {
                        let rank = in_slot.unwrap_or(0) + 1;
                        item.child(badge(
                            format!("#{rank}"),
                            theme.subtle,
                            theme.divider,
                            theme.muted,
                        ))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(rule) = this.config.rules.get_mut(index) {
                            match slot {
                                Some(slot) => rule.set_network_at(slot, chosen.clone()),
                                None => rule.add_fallback(chosen.clone()),
                            }
                            this.save(cx);
                        }
                    }))
            })
            .collect();
        let empty = items.is_empty();
        let title = if adding { "ADD FALLBACK WI-FI" } else { "SAVED NETWORKS" };
        let empty_msg = if adding {
            "All saved Wi-Fi networks are already in this list"
        } else {
            "No saved Wi-Fi networks"
        };
        popup(px(250.), theme).child(caption(title, theme)).child(
            div()
                .id("saved-networks")
                .flex()
                .flex_col()
                .max_h(px(280.))
                .overflow_y_scroll()
                .when(empty, |list| {
                    list.child(
                        div().px_2().py_2().text_xs().text_color(theme.muted).child(empty_msg),
                    )
                })
                .children(items),
        )
    }

    fn header(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let subtitle = if self.config.proxy.enabled {
            "Host mode: routing traffic across multiple Wi-Fi adapters at once."
        } else if self.config.client.enabled {
            "Hotspot client mode: auto-enabling proxy only on paired hotspots."
        } else {
            "Automatic Wi-Fi switching per foreground app or browser site."
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().text_lg().font_weight(FontWeight::BOLD).child("Wi-Fi Switcheroo"))
                    .child(div().text_xs().text_color(theme.muted).child(subtitle)),
            )
            .child(button("refresh", theme).child("Refresh").on_click(cx.listener(
                |this, _, _, cx| {
                    this.reload();
                    this.refresh_apps(cx);
                    this.request_rule_icons(cx);
                    this.probe_proxy(0, cx);
                    cx.notify();
                },
            )))
    }

    fn status_bar(&self, theme: Theme) -> impl IntoElement + use<> {
        let live_names: Vec<String> = if !self.live.is_empty() {
            self.live.clone()
        } else {
            self.connected.iter().cloned().collect()
        };
        let online = !live_names.is_empty();
        let proxy = &self.config.proxy;
        let saved = format!("{} saved", self.networks.len(),);
        card(theme).child(
            row(theme, true)
                .flex_wrap()
                .gap_2()
                .when(!online, |r| {
                    r.child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(6.))
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(theme.divider)
                            .bg(theme.subtle)
                            .child(div().size(px(7.)).rounded_full().bg(theme.muted))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.muted)
                                    .child("OFFLINE"),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted)
                            .child("No active Wi-Fi"),
                    )
                })
                .when(online, |r| {
                    r.child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.))
                            .children(live_names.into_iter().map(|name| {
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(6.))
                                    .px(px(8.))
                                    .py(px(3.))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(theme.success)
                                    .bg(theme.success_bg)
                                    .child(div().size(px(7.)).rounded_full().bg(theme.success))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.success)
                                            .child(name),
                                    )
                            })),
                    )
                })
                .when(proxy.enabled, |r| {
                    let (label, bg, border, fg) = match self.proxy_health {
                        ProxyHealth::Running => (
                            format!("PROXY :{} LIVE", proxy.listen.port()),
                            theme.success_bg,
                            theme.success,
                            theme.success,
                        ),
                        ProxyHealth::PortInUse => (
                            format!("PORT :{} IN USE", proxy.listen.port()),
                            theme.error_bg,
                            theme.error,
                            theme.error,
                        ),
                        ProxyHealth::Stopped => (
                            "PROXY STOPPED".to_owned(),
                            theme.warning_bg,
                            theme.warning,
                            theme.warning,
                        ),
                        ProxyHealth::Checking | ProxyHealth::Off => (
                            format!("PROXY :{}", proxy.listen.port()),
                            theme.subtle,
                            theme.border,
                            theme.text,
                        ),
                    };
                    r.child(badge(label, bg, border, fg))
                })
                .when(proxy.enabled && proxy.is_shared(), |r| {
                    r.child(badge("HOTSPOT", theme.subtle, theme.border, theme.text))
                })
                .when(self.config.client.enabled, |r| {
                    let matched = self.config.client.matching(&self.live).is_some();
                    let (label, bg, border, fg) = if matched {
                        ("CLIENT ACTIVE", theme.success_bg, theme.success, theme.success)
                    } else {
                        ("CLIENT STANDBY", theme.subtle, theme.border, theme.muted)
                    };
                    r.child(badge(label, bg, border, fg))
                })
                .child(badge(saved, theme.subtle, theme.divider, theme.muted)),
        )
    }

    fn mode_tabs(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let apps_selected = self.tab == Tab::Apps;
        let proxy_selected = self.tab == Tab::Proxy;
        let client_selected = self.tab == Tab::Client;
        let proxy_on = self.config.proxy.enabled;
        let client_on = self.config.client.enabled;
        let client_active = self.config.client.matching(&self.live).is_some();
        let rules_count = self.config.rules.len();
        let tab_item = |id: &'static str, selected: bool| {
            let base = div()
                .id(id)
                .role(Role::Button)
                .aria_selected(selected)
                .tab_index(0)
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .h(px(32.))
                .px_3()
                .rounded(px(4.))
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .cursor_pointer()
                .focus_visible(move |style| style.border_1().border_color(theme.text));
            if selected {
                base.bg(theme.accent).text_color(theme.on_accent)
            } else {
                base.text_color(theme.muted)
                    .hover(move |style| style.bg(theme.hover).text_color(theme.text))
            }
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .p(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.subtle)
            .child(
                tab_item("tab-apps", apps_selected)
                    .child("App Rules")
                    .when(rules_count > 0, |t| {
                        t.child(
                            div()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(3.))
                                .bg(if apps_selected { theme.accent_hover } else { theme.card })
                                .text_color(if apps_selected {
                                    theme.on_accent
                                } else {
                                    theme.muted
                                })
                                .child(rules_count.to_string()),
                        )
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.commit_edit(cx);
                        this.menu = None;
                        this.tab = Tab::Apps;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    })),
            )
            .child(
                tab_item("tab-proxy", proxy_selected)
                    .when(proxy_on, |t| {
                        t.child(div().size(px(7.)).flex_none().rounded_full().bg(theme.success))
                    })
                    .child("Multi-Wi-Fi Host")
                    .when(self.adapters > 1, |t| {
                        t.child(
                            div()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(3.))
                                .bg(if proxy_selected { theme.accent_hover } else { theme.card })
                                .text_color(if proxy_selected {
                                    theme.on_accent
                                } else {
                                    theme.muted
                                })
                                .child(format!("{}x", self.adapters)),
                        )
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.commit_url_edit(cx);
                        this.commit_edit(cx);
                        this.menu = None;
                        this.tab = Tab::Proxy;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    })),
            )
            .child(
                tab_item("tab-client", client_selected)
                    .when(client_on, |t| {
                        t.child(
                            div().size(px(7.)).flex_none().rounded_full().bg(if client_active {
                                theme.success
                            } else {
                                theme.warning
                            }),
                        )
                    })
                    .child("Hotspot Client")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.commit_url_edit(cx);
                        this.commit_edit(cx);
                        this.menu = None;
                        this.tab = Tab::Client;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    })),
            )
    }

    fn rule_row(
        &self,
        index: usize,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let rule = &self.config.rules[index];
        let name = self.names.get(index).cloned().unwrap_or_default();
        let priority_list = rule.networks();
        let has_fallbacks = priority_list.len() > 1;
        let can_add_fallback = self.networks.iter().any(|n| !priority_list.iter().any(|p| p == n));
        let any_missing = !self.networks.is_empty()
            && priority_list.iter().any(|net| !self.networks.iter().any(|n| n == net));
        let is_browser = is_browser_path(&rule.app);
        let editing_url =
            self.url_edit.as_ref().filter(|(i, _)| *i == index).map(|(_, s)| s.clone());
        let url_label = rule
            .url
            .as_deref()
            .filter(|u| !u.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| "Any URL (click to filter)".to_owned());
        let has_url = rule.url.as_deref().is_some_and(|u| !u.trim().is_empty());
        let add_fallback_menu = (self.menu == Some(Menu::AddFallback(index)))
            .then(|| floating(self.network_menu(index, None, theme, cx)));

        let network_slots: Vec<_> = priority_list
            .iter()
            .enumerate()
            .map(|(slot, net)| {
                let is_live = self.is_live_network(net);
                let slot_missing =
                    !self.networks.is_empty() && !self.networks.iter().any(|n| n == net);
                let menu = (self.menu == Some(Menu::Network { rule: index, slot }))
                    .then(|| floating(self.network_menu(index, Some(slot), theme, cx)));
                let slot_id = index * 100 + slot;
                let total_slots = priority_list.len();
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                button(("choose-network", slot_id), theme)
                                    .flex_1()
                                    .min_w_0()
                                    .h(px(if slot == 0 { 32. } else { 28. }))
                                    .justify_between()
                                    .gap(px(6.))
                                    .when(slot_missing, |b| b.border_color(theme.warning))
                                    .aria_label(format!(
                                        "Priority {} network for {name}: {net}",
                                        slot + 1
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_1()
                                            .min_w_0()
                                            .items_center()
                                            .gap(px(6.))
                                            .when(has_fallbacks, |d| {
                                                d.child(
                                                    div()
                                                        .flex_none()
                                                        .text_xs()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(theme.muted)
                                                        .child(format!("{}.", slot + 1)),
                                                )
                                            })
                                            .when(is_live, |d| {
                                                d.child(
                                                    div()
                                                        .size(px(7.))
                                                        .flex_none()
                                                        .rounded_full()
                                                        .bg(theme.success),
                                                )
                                            })
                                            .child(div().truncate().child(net.clone())),
                                    )
                                    .child(
                                        div().text_xs().text_color(theme.muted).child("\u{25BE}"),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.toggle_menu(
                                            Menu::Network { rule: index, slot },
                                            window,
                                            cx,
                                        )
                                    })),
                            )
                            .when(has_fallbacks && slot > 0, |r| {
                                r.child(
                                    mini_icon_button(
                                        ("net-up", slot_id),
                                        "Move up in priority",
                                        "\u{2191}",
                                        theme,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if let Some(rule) = this.config.rules.get_mut(index) {
                                                rule.move_network_up(slot);
                                                this.save(cx);
                                            }
                                        },
                                    )),
                                )
                            })
                            .when(has_fallbacks && slot + 1 < total_slots, |r| {
                                r.child(
                                    mini_icon_button(
                                        ("net-down", slot_id),
                                        "Move down in priority",
                                        "\u{2193}",
                                        theme,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if let Some(rule) = this.config.rules.get_mut(index) {
                                                rule.move_network_down(slot);
                                                this.save(cx);
                                            }
                                        },
                                    )),
                                )
                            })
                            .when(has_fallbacks, |r| {
                                r.child(
                                    mini_icon_button(
                                        ("net-del", slot_id),
                                        "Remove fallback network",
                                        "\u{00D7}",
                                        theme,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if let Some(rule) = this.config.rules.get_mut(index) {
                                                rule.remove_network_at(slot);
                                                this.save(cx);
                                            }
                                        },
                                    )),
                                )
                            }),
                    )
                    .children(menu)
            })
            .collect();

        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_3()
            .when(index > 0, |row| row.border_t_1().border_color(theme.divider))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_3()
                    .min_w_0()
                    .child(self.app_icon_box(Path::new(&rule.app), &name, false, false, theme))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(theme.muted)
                                    .child(rule.app.clone()),
                            )
                            .when(any_missing, |col| {
                                col.child(div().pt(px(2.)).flex().child(badge(
                                    "Profile missing in Windows",
                                    theme.warning_bg,
                                    theme.warning,
                                    theme.warning,
                                )))
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .w(px(204.))
                            .children(network_slots)
                            .when(can_add_fallback || has_fallbacks, |col| {
                                col.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .pt(px(2.))
                                        .when(can_add_fallback, |bar| {
                                            bar.child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .child(
                                                        div()
                                                            .id(("add-fallback", index))
                                                            .px(px(6.))
                                                            .py(px(1.))
                                                            .rounded(px(4.))
                                                            .border_1()
                                                            .border_color(theme.divider)
                                                            .bg(theme.card)
                                                            .text_xs()
                                                            .text_color(theme.muted)
                                                            .whitespace_nowrap()
                                                            .cursor_pointer()
                                                            .hover(move |s| {
                                                                s.border_color(theme.border)
                                                                    .bg(theme.hover)
                                                                    .text_color(theme.text)
                                                            })
                                                            .child("+ Fallback Wi-Fi")
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.toggle_menu(
                                                                        Menu::AddFallback(index),
                                                                        window,
                                                                        cx,
                                                                    )
                                                                },
                                                            )),
                                                    )
                                                    .children(add_fallback_menu),
                                            )
                                        })
                                        .when(has_fallbacks, |bar| {
                                            bar.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted)
                                                    .truncate()
                                                    .child("else: current"),
                                            )
                                        }),
                                )
                            }),
                    )
                    .child(
                        plain_button(("remove", index), theme)
                            .flex_none()
                            .aria_label(format!("Remove the rule for {name}"))
                            .border_color(theme.divider)
                            .bg(theme.card)
                            .text_color(theme.muted)
                            .hover(move |style| {
                                style
                                    .border_color(theme.error)
                                    .bg(theme.error_bg)
                                    .text_color(theme.error)
                            })
                            .child("Remove")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some((edit_idx, _)) = this.url_edit {
                                    if edit_idx == index {
                                        this.url_edit = None;
                                        this.url_edit_is_new = false;
                                    } else {
                                        this.commit_url_edit(cx);
                                    }
                                }
                                if index < this.config.rules.len() {
                                    this.config.rules.remove(index);
                                    this.save(cx);
                                }
                            })),
                    ),
            )
            .when(is_browser, |item| {
                let url_control = if let Some(draft) = editing_url {
                    div()
                        .id(("url-input", index))
                        .role(Role::TextInput)
                        .aria_label("URL or domain filter")
                        .tab_index(0)
                        .track_focus(&self.url_focus)
                        .on_key_down(cx.listener(Self::handle_url_key))
                        .on_click(cx.listener(|this, _, window, cx| {
                            window.focus(&this.url_focus, cx);
                        }))
                        .flex_1()
                        .min_w_0()
                        .h(px(26.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(theme.accent)
                        .bg(theme.card)
                        .text_xs()
                        .cursor_text()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_color(if draft.is_empty() { theme.muted } else { theme.text })
                                .child(if draft.is_empty() {
                                    "e.g. staging.example.com or *.internal|".to_owned()
                                } else {
                                    format!("{draft}|")
                                }),
                        )
                        .into_any_element()
                } else {
                    div()
                        .id(("url-chip", index))
                        .flex_1()
                        .min_w_0()
                        .h(px(26.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(if has_url { theme.border } else { theme.divider })
                        .bg(if has_url { theme.subtle } else { theme.card })
                        .text_xs()
                        .font_weight(if has_url { FontWeight::MEDIUM } else { FontWeight::NORMAL })
                        .text_color(if has_url { theme.text } else { theme.muted })
                        .cursor_pointer()
                        .hover(move |s| s.border_color(theme.border).text_color(theme.text))
                        .child(div().flex_1().min_w_0().truncate().child(url_label))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.start_url_edit(index, false, window, cx);
                        }))
                        .into_any_element()
                };
                item.child(
                    div()
                        .pl(px(44.))
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.muted)
                                .whitespace_nowrap()
                                .child("URL"),
                        )
                        .child(url_control)
                        .child(
                            div()
                                .id(("add-url-rule", index))
                                .flex_none()
                                .h(px(26.))
                                .px(px(8.))
                                .flex()
                                .items_center()
                                .rounded(px(4.))
                                .border_1()
                                .border_color(theme.divider)
                                .bg(theme.card)
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted)
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .hover(move |s| {
                                    s.border_color(theme.border)
                                        .bg(theme.hover)
                                        .text_color(theme.text)
                                })
                                .child("+ URL rule")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.add_browser_url_rule(index, window, cx);
                                })),
                        ),
                )
            })
    }

    fn rules(
        &self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let count = self.config.rules.len();
        let rows: Vec<_> = (0..count).map(|i| self.rule_row(i, theme, cx)).collect();
        let empty = rows.is_empty();
        let menu =
            (self.menu == Some(Menu::Apps)).then(|| floating(self.app_menu(theme, window, cx)));
        let browser_menu =
            (self.menu == Some(Menu::BrowserApps)).then(|| floating(self.browser_menu(theme, cx)));
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child("App & website rules"),
                                    )
                                    .child(badge(
                                        count.to_string(),
                                        theme.subtle,
                                        theme.border,
                                        theme.text,
                                    )),
                            )
                            .child(caption_text(
                                "Switch automatically by foreground app or browser website URL.",
                                theme,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .flex_none()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        button("add-website", theme)
                                            .child("+ Website rule")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.toggle_menu(Menu::BrowserApps, window, cx)
                                            })),
                                    )
                                    .children(browser_menu),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(highlighted_button("add", theme).child("+ Add app").on_click(
                                        cx.listener(|this, _, window, cx| {
                                            this.toggle_menu(Menu::Apps, window, cx)
                                        }),
                                    ))
                                    .children(menu),
                            ),
                    ),
            )
            .child(card(theme).children(rows).when(empty, |card| {
                card.child(
                    div()
                        .m_3()
                        .py_8()
                        .px_4()
                        .rounded(px(5.))
                        .border_1()
                        .border_dashed()
                        .border_color(theme.divider)
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child("No rules yet"),
                        )
                        .child(
                            div().text_xs().text_color(theme.muted).child(
                                "Use \"+ Add app\" for any program, or \"+ Website rule\" for browser URL rules.",
                            ),
                        ),
                )
            }))
    }

    fn general(
        &self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let periodic = self.config.periodic_check;
        let is_custom_interval =
            !INTERVALS.iter().any(|(seconds, _)| *seconds == self.config.check_every_seconds);
        let interval_focused = self.interval_focus.is_focused(window);
        let intervals = INTERVALS.map(|(seconds, label)| {
            let selected = !interval_focused && self.config.check_every_seconds == seconds;
            let id = ("interval", seconds as usize);
            segment(id, label, selected, theme).on_click(cx.listener(move |this, _, window, cx| {
                this.config.check_every_seconds = seconds;
                window.focus(&this.focus, cx);
                this.save(cx);
            }))
        });
        let custom_interval_box = div()
            .id("custom-interval")
            .role(Role::TextInput)
            .aria_label("Custom check interval in seconds")
            .tab_index(0)
            .track_focus(&self.interval_focus)
            .on_key_down(cx.listener(Self::handle_interval_key))
            .on_click(cx.listener(|this, _, window, cx| {
                this.interval_fresh = true;
                window.focus(&this.interval_focus, cx);
                cx.notify();
            }))
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_1()
            .w(px(76.))
            .h(px(34.))
            .px(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(if interval_focused || is_custom_interval {
                theme.accent
            } else {
                theme.border
            })
            .bg(if is_custom_interval && !interval_focused { theme.accent } else { theme.card })
            .text_color(if is_custom_interval && !interval_focused {
                theme.on_accent
            } else {
                theme.text
            })
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .cursor_text()
            .child(div().truncate().child(if interval_focused {
                format!("{}|", self.interval_input)
            } else {
                self.interval_input.clone()
            }))
            .child(
                div()
                    .flex_none()
                    .text_color(if is_custom_interval && !interval_focused {
                        theme.on_accent
                    } else {
                        theme.muted
                    })
                    .child("s"),
            );
        let appearances = [
            (Appearance::System, "System"),
            (Appearance::Light, "Light"),
            (Appearance::Dark, "Dark"),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (mode, label))| {
            let selected = self.config.appearance == mode;
            segment(("appearance", i), label, selected, theme).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.config.appearance = mode;
                    this.save(cx);
                },
            ))
        });
        div().flex_none().flex().flex_col().gap_3().child(heading("General", "", theme)).child(
            card(theme)
                .child(
                    row(theme, true)
                        .child(setting(
                            "Check periodically",
                            "Switch back if the network changes while you use a paired app.",
                            theme,
                        ))
                        .child(switch("periodic", "Check periodically", periodic, theme).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.config.periodic_check = !this.config.periodic_check;
                                this.save(cx);
                            }),
                        )),
                )
                .when(periodic, |card| {
                    card.child(
                        row(theme, false)
                            .child(setting(
                                "Check every",
                                "Pick a preset or type custom seconds (min 5 s).",
                                theme,
                            ))
                            .child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap_2()
                                    .child(segmented_group(theme).children(intervals))
                                    .child(custom_interval_box),
                            ),
                    )
                })
                .child(
                    row(theme, false)
                        .child(setting("Appearance", "Override system light or dark theme.", theme))
                        .child(segmented_group(theme).children(appearances)),
                )
                .child(
                    row(theme, false)
                        .child(setting(
                            if cfg!(target_os = "macos") {
                                "Start at login"
                            } else {
                                "Start with Windows"
                            },
                            if cfg!(target_os = "macos") {
                                "Launch quietly in the menu bar when you sign in."
                            } else {
                                "Launch quietly in the system tray at sign-in."
                            },
                            theme,
                        ))
                        .child(
                            switch(
                                "autostart",
                                if cfg!(target_os = "macos") {
                                    "Start at login"
                                } else {
                                    "Start with Windows"
                                },
                                self.starts_with_system,
                                theme,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                let wanted = !this.starts_with_system;
                                if let Err(error) = system::set_starts_with_system(wanted) {
                                    this.problem = Some(
                                        format!("Could not change this setting: {error}").into(),
                                    );
                                }
                                this.starts_with_system = system::starts_with_system();
                                cx.notify();
                            })),
                        ),
                ),
        )
    }
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(self.config.appearance, window.appearance());
        let location_off = self.problem.as_ref().is_some_and(|p| p.starts_with("Turn on location"));
        div()
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .bg(theme.background)
            .text_color(theme.text)
            .font_family(self.font.clone())
            .text_sm()
            .on_action(cx.listener(|_, _: &FocusNext, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &FocusPrevious, window, cx| window.focus_prev(cx)))
            .on_action(cx.listener(|this, _: &CloseMenu, window, cx| {
                this.menu = None;
                this.app_query.clear();
                window.focus(&this.focus, cx);
                cx.notify();
            }))
            .child(
                div().id("page").size_full().overflow_y_scroll().child(
                    div()
                        .w_full()
                        .p_6()
                        .flex()
                        .flex_col()
                        .gap_5()
                        .child(self.header(theme, cx))
                        .child(self.status_bar(theme))
                        .child(self.mode_tabs(theme, cx))
                        .children(self.problem.clone().map(|problem| {
                            div()
                                .flex_none()
                                .flex()
                                .flex_col()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(theme.error)
                                .bg(theme.error_bg)
                                .shadow(theme.colored_shadow(theme.error, 3.))
                                .child(
                                    row(theme, true)
                                        .child(
                                            div()
                                                .flex_1()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.error)
                                                .child(problem),
                                        )
                                        .when(location_off, |row| {
                                            row.child(
                                                button("location", theme)
                                                    .flex_none()
                                                    .child("Open settings")
                                                    .on_click(|_, _, _| {
                                                        system::open_location_settings()
                                                    }),
                                            )
                                        }),
                                )
                        }))
                        .when(self.tab == Tab::Apps && self.config.proxy.enabled, |page| {
                            page.child(
                                card(theme).child(
                                    row(theme, true)
                                        .bg(theme.subtle)
                                        .child(setting(
                                            "Multi-Wi-Fi proxy is active",
                                            "Whole-PC switching is paused. Rules below apply to local apps using the proxy.",
                                            theme,
                                        ))
                                        .child(
                                            button("jump-proxy", theme)
                                                .flex_none()
                                                .child("Proxy settings")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.tab = Tab::Proxy;
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                            )
                        })
                        .when(self.tab == Tab::Apps, |page| {
                            page.child(self.rules(theme, window, cx))
                                .child(self.general(theme, window, cx))
                        })
                        .when(self.tab == Tab::Proxy, |page| {
                            page.child(self.routing(theme, window, cx))
                        })
                        .when(self.tab == Tab::Client, |page| {
                            page.child(self.hotspot_client(theme, cx))
                        }),
                ),
            )
            // Catches the click that closes an open menu.
            .when(self.menu.is_some(), |page| {
                page.child(deferred(
                    div()
                        .id("backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .occlude()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.menu = None;
                            this.app_query.clear();
                            cx.notify();
                        })),
                ))
            })
    }
}

fn heading(title: &'static str, detail: &'static str, theme: Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child(title))
        .when(!detail.is_empty(), |div| div.child(caption_text(detail, theme)))
}

fn setting(title: &'static str, detail: &'static str, theme: Theme) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(div().font_weight(FontWeight::MEDIUM).child(title))
        .when(!detail.is_empty(), |div| div.child(caption_text(detail, theme)))
}

fn caption_text(text: &'static str, theme: Theme) -> Div {
    div().text_xs().text_color(theme.muted).child(text)
}

fn caption(text: &'static str, theme: Theme) -> Div {
    div()
        .flex_none()
        .px_2()
        .py_1()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.muted)
        .child(text)
}

fn badge(
    label: impl Into<SharedString>,
    bg: gpui::Rgba,
    border: gpui::Rgba,
    fg: gpui::Rgba,
) -> Div {
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .whitespace_nowrap()
        .child(label.into())
}

fn card(theme: Theme) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .rounded(px(6.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.card)
        .shadow(theme.hard_shadow(3.))
}

fn row(theme: Theme, first: bool) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_3()
        .px_4()
        .py_3()
        .when(!first, |row| row.border_t_1().border_color(theme.divider))
}

fn segmented_group(theme: Theme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .p(px(3.))
        .rounded(px(6.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.subtle)
}

fn segment(
    id: impl Into<ElementId>,
    label: &'static str,
    selected: bool,
    theme: Theme,
) -> Stateful<Div> {
    let base = div()
        .id(id)
        .role(Role::Button)
        .aria_selected(selected)
        .tab_index(0)
        .flex()
        .items_center()
        .h(px(26.))
        .px(px(10.))
        .rounded(px(4.))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .focus_visible(move |style| style.border_1().border_color(theme.text))
        .child(label);
    if selected {
        base.bg(theme.accent).text_color(theme.on_accent)
    } else {
        base.text_color(theme.muted)
            .hover(move |style| style.bg(theme.hover).text_color(theme.text))
    }
}

fn button(id: impl Into<ElementId>, theme: Theme) -> Stateful<Div> {
    plain_button(id, theme)
        .border_color(theme.border)
        .bg(theme.card)
        .shadow(theme.hard_shadow(2.))
        .hover(move |style| style.bg(theme.hover))
}

fn highlighted_button(id: impl Into<ElementId>, theme: Theme) -> Stateful<Div> {
    plain_button(id, theme)
        .border_color(theme.border)
        .bg(theme.accent)
        .text_color(theme.on_accent)
        .shadow(theme.hard_shadow(2.))
        .hover(move |style| style.bg(theme.accent_hover))
}

fn plain_button(id: impl Into<ElementId>, theme: Theme) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .tab_index(0)
        .flex()
        .items_center()
        .h(px(32.))
        .px_3()
        .rounded(px(5.))
        .border_1()
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .focus_visible(move |style| style.border_color(theme.text))
}

fn mini_icon_button(
    id: impl Into<ElementId>,
    label: &'static str,
    symbol: &'static str,
    theme: Theme,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .tab_index(0)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(24.))
        .rounded(px(4.))
        .border_1()
        .border_color(theme.divider)
        .bg(theme.card)
        .text_xs()
        .text_color(theme.muted)
        .cursor_pointer()
        .hover(move |style| style.border_color(theme.border).bg(theme.hover).text_color(theme.text))
        .focus_visible(move |style| style.border_color(theme.text))
        .child(symbol)
}

fn switch(id: &'static str, label: &'static str, on: bool, theme: Theme) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Switch)
        .aria_label(label)
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .tab_index(0)
        .flex_none()
        .flex()
        .items_center()
        .w(px(42.))
        .h(px(24.))
        .px(px(3.))
        .rounded(px(5.))
        .border_1()
        .border_color(theme.border)
        .cursor_pointer()
        .focus_visible(move |style| style.border_color(theme.text))
        .map(|track| {
            if on {
                track.justify_end().bg(theme.accent)
            } else {
                track.justify_start().bg(theme.switch_off)
            }
        })
        .child(
            div()
                .size(px(16.))
                .rounded(px(3.))
                .border_1()
                .border_color(if on { theme.accent } else { theme.border })
                .bg(if on { theme.on_accent } else { theme.card }),
        )
}

fn popup(width: gpui::Pixels, theme: Theme) -> Div {
    div()
        .mt_1()
        .w(width)
        .p_1()
        .flex()
        .flex_col()
        .rounded(px(6.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.card)
        .text_color(theme.text)
        .shadow(theme.hard_shadow(4.))
        .occlude()
}

fn menu_item(id: impl Into<ElementId>, theme: Theme) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::MenuItem)
        .tab_index(0)
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .h(px(32.))
        .px_2()
        .rounded(px(4.))
        .cursor_pointer()
        .hover(move |style| style.bg(theme.hover))
        .focus_visible(move |style| style.bg(theme.hover))
}

/// Draws a menu on top of everything else, below the button before it.
fn floating(menu: impl IntoElement) -> impl IntoElement {
    deferred(anchored().snap_to_window_with_margin(px(8.)).child(menu)).priority(1)
}

fn icon_cache_key(path: &Path) -> String {
    path.to_string_lossy().to_ascii_lowercase()
}

fn to_render_image(icon: AppIcon) -> Option<Arc<RenderImage>> {
    let buffer = image::RgbaImage::from_raw(icon.width, icon.height, icon.bgra)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}

fn check_local_proxy(port: u16) -> ProxyHealth {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(250)) else {
        return ProxyHealth::Stopped;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
    if stream.write_all(b"GET /proxy.pac HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").is_err() {
        return ProxyHealth::PortInUse;
    }
    let mut buf = [0u8; 512];
    let n = stream.read(&mut buf).unwrap_or(0);
    let reply = String::from_utf8_lossy(&buf[..n]);
    if reply.contains("FindProxyForURL") { ProxyHealth::Running } else { ProxyHealth::PortInUse }
}

fn check_remote_proxy(proxy: &str) -> bool {
    let Ok(address) = proxy.parse::<SocketAddr>() else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(450)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(450)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(450)));
    let req = format!("GET /proxy.pac HTTP/1.1\r\nHost: {proxy}\r\n\r\n");
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 512];
    let n = stream.read(&mut buf).unwrap_or(0);
    String::from_utf8_lossy(&buf[..n]).contains("FindProxyForURL")
}
