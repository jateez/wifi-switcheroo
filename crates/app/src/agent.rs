//! The background program: connects OS events to the switching engine.

use std::cell::RefCell;
use std::error::Error;
use std::path::PathBuf;
use std::time::Instant;

use switcheroo_core::{
    ClientConfig, Config, Engine, Event, HotspotRule, Network, Reason, RecentApps,
};
use switcheroo_platform::shell::{self, Handler, Input, MenuItem, Shell};
use switcheroo_platform::wifi::Wifi;
use switcheroo_platform::{WifiError, system};

use crate::proxy::Proxy;

const NAME: &str = "Wi-Fi Switcheroo";

const CMD_PAUSE: u16 = 1;
const CMD_PERIODIC: u16 = 2;
const CMD_AUTOSTART: u16 = 3;
const CMD_SETTINGS: u16 = 4;
const CMD_QUIT: u16 = 5;

macro_rules! log {
    ($($arg:tt)*) => { if cfg!(debug_assertions) { eprintln!($($arg)*) } };
}

pub fn run() -> Result<(), Box<dyn Error>> {
    shell::run(NAME, Agent::new)?;
    Ok(())
}

/// Opens the Wi-Fi service when first needed, and again if it was restarted.
struct Device {
    wifi: RefCell<Option<Wifi>>,
    shell: Shell,
}

impl Device {
    fn with<T>(&self, work: impl FnOnce(&Wifi) -> Result<T, WifiError>) -> Result<T, WifiError> {
        let mut slot = self.wifi.borrow_mut();
        let wifi = match slot.take() {
            Some(wifi) => wifi,
            None => {
                let wifi = Wifi::open()?;
                wifi.watch(self.shell)?;
                wifi
            }
        };
        let result = work(&wifi);
        if !matches!(result, Err(WifiError::Os(_))) {
            *slot = Some(wifi);
        }
        result
    }
}

impl Network for Device {
    type Error = WifiError;

    fn current(&self) -> Result<Option<String>, WifiError> {
        self.with(|wifi| Ok(wifi.current()?.map(|connection| connection.profile)))
    }

    fn in_range(&self) -> Result<Vec<String>, WifiError> {
        self.with(Wifi::in_range)
    }

    fn scan(&self) -> Result<(), WifiError> {
        log!("scanning");
        self.with(Wifi::scan)
    }

    fn connect(&self, network: &str) -> Result<(), WifiError> {
        log!("connecting to {network}");
        self.with(|wifi| wifi.connect(network))
    }
}

struct Agent {
    engine: Engine,
    device: Device,
    config_file: PathBuf,
    recent_file: PathBuf,
    recents: RecentApps,
    own_exe: Option<PathBuf>,
    last_recorded: Option<PathBuf>,
    /// Set when the last notification was about location access.
    needs_location: bool,
    proxy: Option<Proxy>,
    client_config: ClientConfig,
    /// Tracks the hotspot proxy we ourselves applied, so we only restore what we touched.
    applied_hotspot: Option<(HotspotRule, bool)>,
}

impl Drop for Agent {
    fn drop(&mut self) {
        if let Some((_, had_cli_env)) = self.applied_hotspot.take() {
            let _ = system::clear_hotspot_proxy(had_cli_env);
        }
    }
}

impl Agent {
    fn new(shell: Shell) -> Self {
        let recent_file = system::recent_apps_file();
        let recents = RecentApps::load(&recent_file).unwrap_or_default();
        let mut agent = Self {
            engine: Engine::new(Config::default()),
            device: Device { wifi: RefCell::new(None), shell },
            config_file: system::config_file(),
            recent_file,
            recents,
            own_exe: std::env::current_exe().ok(),
            last_recorded: None,
            needs_location: false,
            proxy: None,
            client_config: ClientConfig::default(),
            applied_hotspot: None,
        };
        agent.reload(shell);
        // Starts listening for Wi-Fi events. If it fails now, it is tried again when needed.
        if let Err(error) = agent.device.current() {
            log!("wifi: {error}");
        }
        agent
    }

    fn sync_hotspot_client(&mut self, shell: Shell) {
        let connected: Vec<String> = self
            .device
            .with(Wifi::links)
            .map(|links| {
                links.into_iter().filter_map(|(_, c)| c).flat_map(|c| [c.profile, c.ssid]).collect()
            })
            .unwrap_or_default();
        let wanted = self
            .client_config
            .matching(&connected)
            .cloned()
            .map(|rule| (rule, self.client_config.cli_env));
        if wanted.is_none() && self.applied_hotspot.is_none() {
            if let Some(had_cli_env) = system::stale_hotspot_proxy() {
                let _ = system::clear_hotspot_proxy(had_cli_env);
                log!("recovered stale hotspot proxy from previous session");
            }
            return;
        }
        if wanted == self.applied_hotspot {
            return;
        }
        match wanted {
            Some((rule, cli_env)) => {
                // If CLI env was previously on and is now toggled off, clear old env vars first.
                let clearing_cli =
                    self.applied_hotspot.as_ref().is_some_and(|(_, prev)| *prev && !cli_env);
                if clearing_cli {
                    let _ = system::clear_hotspot_proxy(true);
                }
                match system::apply_hotspot_proxy(&rule.proxy, rule.use_pac, cli_env) {
                    Ok(()) => {
                        log!("hotspot client active: {} -> {}", rule.ssid, rule.proxy);
                        self.applied_hotspot = Some((rule, cli_env));
                    }
                    Err(error) => {
                        shell.notify(NAME, &format!("Could not apply hotspot proxy: {error}"));
                    }
                }
            }
            None => {
                if let Some((_, had_cli_env)) = self.applied_hotspot.take() {
                    if let Err(error) = system::clear_hotspot_proxy(had_cli_env) {
                        shell.notify(NAME, &format!("Could not restore direct proxy: {error}"));
                    } else {
                        log!("hotspot client cleared; restored direct proxy");
                    }
                }
            }
        }
    }

    fn record_recent(&mut self, path: &PathBuf) {
        if self.own_exe.as_ref() == Some(path) || self.last_recorded.as_ref() == Some(path) {
            return;
        }
        let valid_ext = if cfg!(target_os = "macos") { "app" } else { "exe" };
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case(valid_ext)) {
            return;
        }
        self.last_recorded = Some(path.clone());
        self.recents.record_now(&path.to_string_lossy());
        let _ = self.recents.save(&self.recent_file);
    }

    fn reload(&mut self, shell: Shell) {
        match Config::load(&self.config_file) {
            Ok(mut config) => {
                log!("{} rules", config.rules.len());
                self.update_proxy(&config, shell);
                self.client_config = config.client.clone();
                self.sync_hotspot_client(shell);
                if self.proxy.is_some() {
                    // The proxy needs each network to stay on its adapter, so the
                    // network must not follow the app in front as well.
                    config.rules.clear();
                }
                self.engine.set_config(config, Instant::now());
            }
            Err(error) => {
                log!("settings: {error}");
                shell.notify(NAME, "The settings file could not be read, so it was not applied.");
            }
        }
    }

    fn update_proxy(&mut self, config: &Config, shell: Shell) {
        if let Some(proxy) = &self.proxy
            && proxy.listens_for(&config.proxy)
        {
            return proxy.set_config(config.clone());
        }
        // Stops the old one first, which may be using the same port.
        self.proxy = None;
        if config.proxy.enabled {
            match Proxy::start(config.clone(), false) {
                Ok(proxy) => self.proxy = Some(proxy),
                Err(error) => shell.notify(NAME, &format!("Could not start the proxy: {error}")),
            }
        }
    }

    fn work(&mut self, shell: Shell) {
        let now = Instant::now();
        if let Some(Event::Failed { network, reason }) = self.engine.run(&self.device, now) {
            log!("failed: {network}: {reason:?}");
            self.needs_location = matches!(reason, Reason::Error(WifiError::LocationDenied));
            let text = match reason {
                Reason::OutOfRange => {
                    format!("{network} not in range — staying on current Wi-Fi.")
                }
                Reason::TimedOut => {
                    format!("Could not connect to {network} — staying on current Wi-Fi.")
                }
                Reason::Error(WifiError::LocationDenied) => {
                    if cfg!(target_os = "macos") {
                        "macOS hides Wi-Fi names until Location Services is allowed for \
                         Wi-Fi Switcheroo."
                            .to_owned()
                    } else {
                        "Windows only shows Wi-Fi details to apps with location access. \
                         Click here to allow it."
                            .to_owned()
                    }
                }
                Reason::Error(error) => format!("Could not switch to {network}: {error}."),
            };
            shell.notify(NAME, &text);
        }
        let wait = self.engine.next_wake().map(|at| at.saturating_duration_since(Instant::now()));
        shell.set_timer(wait);
    }

    fn toggle_periodic_check(&mut self, shell: Shell) {
        // Read the file again, so a broken or newer one is not overwritten.
        let saved = Config::load(&self.config_file).and_then(|mut config| {
            config.periodic_check = !self.engine.config().periodic_check;
            config.save(&self.config_file)
        });
        match saved {
            Ok(()) => self.reload(shell),
            Err(error) => shell.notify(NAME, &format!("Could not save the settings: {error}")),
        }
    }

    fn command(&mut self, id: u16, shell: Shell) {
        match id {
            CMD_PAUSE => {
                let paused = !self.engine.is_paused();
                self.engine.set_paused(paused, Instant::now());
                let state = if paused { " (paused)" } else { "" };
                shell.set_tooltip(&format!("{NAME}{state}"));
            }
            CMD_PERIODIC => self.toggle_periodic_check(shell),
            CMD_AUTOSTART => {
                if let Err(error) = system::set_starts_with_system(!system::starts_with_system()) {
                    shell.notify(NAME, &format!("Could not change the startup setting: {error}"));
                }
            }
            CMD_SETTINGS => open_settings(shell),
            CMD_QUIT => shell.quit(),
            _ => {}
        }
    }
}

impl Handler for Agent {
    fn handle(&mut self, input: Input, shell: Shell) {
        log!("{input:?}");
        let now = Instant::now();
        match input {
            Input::AppChanged(app, url) => {
                if let Some(path) = &app {
                    self.record_recent(path);
                }
                let app = app.map(|path| path.to_string_lossy().into_owned());
                self.engine.app_changed(app, url, now);
            }
            Input::NetworkChanged => {
                self.engine.network_changed(now);
                self.sync_hotspot_client(shell);
            }
            Input::Timer => {}
            Input::SettingsSaved => self.reload(shell),
            Input::OpenSettings => open_settings(shell),
            Input::NotificationClicked if self.needs_location => system::open_location_settings(),
            Input::NotificationClicked => open_settings(shell),
            Input::Command(id) => self.command(id, shell),
        }
        self.work(shell);
    }

    fn menu(&mut self) -> Vec<MenuItem> {
        let network = match self.device.with(Wifi::links) {
            Ok(links) => {
                let mut names: Vec<String> =
                    links.into_iter().filter_map(|(_, c)| Some(c?.ssid)).collect();
                names.dedup();
                if names.is_empty() {
                    "Not connected".to_owned()
                } else {
                    format!("Connected to {}", names.join(" + "))
                }
            }
            Err(WifiError::LocationDenied) => "Location access is off".to_owned(),
            Err(error) => error.to_string(),
        };
        let command =
            |id, label: &str, checked| MenuItem::Command { id, label: label.to_owned(), checked };
        let mut items = vec![MenuItem::Text(network)];
        if let Some(proxy) = &self.proxy {
            let extra = proxy.pinned_count();
            let label = if extra > 0 {
                format!(
                    "Proxy on {} (+{extra} pinned port{})",
                    proxy.address(),
                    if extra == 1 { "" } else { "s" }
                )
            } else {
                format!("Proxy on {}", proxy.address())
            };
            items.push(MenuItem::Text(label));
        }
        if let Some((rule, _)) = &self.applied_hotspot {
            items.push(MenuItem::Text(format!("Hotspot client: {} ({})", rule.ssid, rule.proxy)));
        }
        items.extend([
            MenuItem::Separator,
            command(CMD_PAUSE, "Pause switching", self.engine.is_paused()),
            command(CMD_PERIODIC, "Check periodically", self.engine.config().periodic_check),
            command(
                CMD_AUTOSTART,
                if cfg!(target_os = "macos") { "Start at login" } else { "Start with Windows" },
                system::starts_with_system(),
            ),
            MenuItem::Separator,
            command(CMD_SETTINGS, "Settings...", false),
            command(CMD_QUIT, "Quit", false),
        ]);
        items
    }
}

/// Starts this same program again as the settings window.
fn open_settings(shell: Shell) {
    let started = std::env::current_exe()
        .and_then(|program| std::process::Command::new(program).arg("--settings").spawn());
    if let Err(error) = started {
        shell.notify(NAME, &format!("Could not open the settings: {error}"));
    }
}
