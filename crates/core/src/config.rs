//! The settings file.

use std::path::Path;
use std::time::Duration;
use std::{fs, io};

use serde::{Deserialize, Serialize};

use crate::{ClientConfig, ProxyConfig, ProxyProfile};

pub const MIN_CHECK_SECONDS: u64 = 5;
pub const MAX_CHECK_SECONDS: u64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Keep checking the network while a paired app stays in front.
    pub periodic_check: bool,
    pub check_every_seconds: u64,
    pub appearance: Appearance,
    /// Sends connections through different Wi-Fi adapters at the same time.
    pub proxy: ProxyConfig,
    /// Saved proxy configurations for different offices, branches, or travel areas.
    #[serde(rename = "proxy_profile", default, skip_serializing_if = "Vec::is_empty")]
    pub proxy_profiles: Vec<ProxyProfile>,
    /// Automatic per-SSID Windows proxy settings when connecting to a Wi-Fi Switcheroo hotspot.
    #[serde(default, skip_serializing_if = "ClientConfig::is_default")]
    pub client: ClientConfig,
    #[serde(rename = "rule")]
    pub rules: Vec<Rule>,
}

/// Pairs one app (and optionally a browser URL filter) with one or more saved Wi-Fi networks
/// in priority order. If none are in range, the app stays on the current Wi-Fi.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// Path of the program.
    pub app: String,
    /// Primary saved Wi-Fi network (priority #1).
    pub network: String,
    /// Optional fallback Wi-Fi networks tried in order when `network` is out of range.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallbacks: Vec<String>,
    /// Optional URL/host filter for browsers (e.g. `staging.example.com` or `*.internal.local`).
    /// When omitted, matches any URL (or acts as a fallback when no URL-specific rule matches).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl Rule {
    /// Ordered, deduplicated Wi-Fi priority list: primary first, then fallbacks.
    pub fn networks(&self) -> Vec<String> {
        let mut list = Vec::with_capacity(1 + self.fallbacks.len());
        for name in std::iter::once(&self.network).chain(self.fallbacks.iter()) {
            let trimmed = name.trim();
            if !trimmed.is_empty() && !list.iter().any(|existing| existing == trimmed) {
                list.push(trimmed.to_owned());
            }
        }
        list
    }

    /// Replaces the network at `slot` (`0` = primary, `1..` = fallbacks).
    /// If `name` already exists in another slot, the two slots are swapped so order stays unique.
    pub fn set_network_at(&mut self, slot: usize, name: String) {
        let mut list = self.networks();
        if slot >= list.len() {
            return;
        }
        if let Some(other) = list.iter().position(|existing| *existing == name) {
            list.swap(slot, other);
        } else {
            list[slot] = name;
        }
        self.apply_networks(list);
    }

    /// Appends a fallback network if it is not already in this rule's priority list.
    pub fn add_fallback(&mut self, name: String) {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut list = self.networks();
        if !list.iter().any(|existing| existing == trimmed) {
            list.push(trimmed.to_owned());
            self.apply_networks(list);
        }
    }

    /// Removes the network at `slot` when at least one other network remains.
    pub fn remove_network_at(&mut self, slot: usize) {
        let mut list = self.networks();
        if list.len() <= 1 || slot >= list.len() {
            return;
        }
        list.remove(slot);
        self.apply_networks(list);
    }

    /// Moves the network at `slot` one priority step higher (towards index 0).
    pub fn move_network_up(&mut self, slot: usize) {
        let mut list = self.networks();
        if slot == 0 || slot >= list.len() {
            return;
        }
        list.swap(slot, slot - 1);
        self.apply_networks(list);
    }

    /// Moves the network at `slot` one priority step lower.
    pub fn move_network_down(&mut self, slot: usize) {
        let mut list = self.networks();
        if slot + 1 >= list.len() {
            return;
        }
        list.swap(slot, slot + 1);
        self.apply_networks(list);
    }

    fn apply_networks(&mut self, mut list: Vec<String>) {
        if let Some(first) = list.first().cloned() {
            self.network = first;
            list.remove(0);
            self.fallbacks = list;
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            periodic_check: true,
            check_every_seconds: 30,
            appearance: Appearance::System,
            proxy: ProxyConfig::default(),
            proxy_profiles: Vec::new(),
            client: ClientConfig::default(),
            rules: Vec::new(),
        }
    }
}

impl Config {
    /// Reads the settings, or returns the defaults if the file does not exist yet.
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(io::Error::other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    /// Writes to a temporary file first, so a crash cannot leave a half-written one.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let text = toml::to_string_pretty(self).map_err(io::Error::other)?;
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        let temporary = path.with_extension("toml.tmp");
        fs::write(&temporary, text)?;
        fs::rename(&temporary, path)
    }

    pub fn check_interval(&self) -> Duration {
        Duration::from_secs(self.check_every_seconds.clamp(MIN_CHECK_SECONDS, MAX_CHECK_SECONDS))
    }

    /// The primary network paired with this app (and optional active browser URL), if any.
    pub fn network_for(&self, app: &str, url: Option<&str>) -> Option<&str> {
        self.rule_for(app, url).map(|rule| rule.network.as_str())
    }

    /// The prioritized list of networks paired with this app (and optional active browser URL).
    ///
    /// URL-specific rules take priority over a generic rule for the same browser,
    /// and longer/more specific URL patterns beat shorter ones.
    pub fn networks_for(&self, app: &str, url: Option<&str>) -> Option<Vec<String>> {
        let list = self.rule_for(app, url)?.networks();
        (!list.is_empty()).then_some(list)
    }

    fn rule_for(&self, app: &str, url: Option<&str>) -> Option<&Rule> {
        let app = without_versions(app);
        let mut best: Option<(usize, &Rule)> = None;
        for rule in &self.rules {
            if without_versions(&rule.app) != app {
                continue;
            }
            let specificity = match rule.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(pattern) => {
                    if url.is_some_and(|active| url_matches(pattern, active)) {
                        1 + pattern.len()
                    } else {
                        continue;
                    }
                }
                None => 0,
            };
            if best.is_none_or(|(score, _)| specificity > score) {
                best = Some((specificity, rule));
            }
        }
        best.map(|(_, rule)| rule)
    }

    /// True if there is already a rule for this app without a URL filter.
    pub fn has_generic_rule(&self, app: &str) -> bool {
        let app = without_versions(app);
        self.rules.iter().any(|rule| {
            without_versions(&rule.app) == app
                && rule.url.as_deref().map(str::trim).is_none_or(str::is_empty)
        })
    }
}

/// True when `path` points to a known web browser executable that supports URL rules.
pub fn is_browser_path(path: &str) -> bool {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path).to_ascii_lowercase();
    matches!(
        file.as_str(),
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
            | "google chrome.app"
            | "safari.app"
            | "microsoft edge.app"
            | "brave browser.app"
            | "firefox.app"
            | "opera.app"
            | "vivaldi.app"
            | "arc.app"
            | "chromium.app"
            | "zen.app"
            | "zen browser.app"
            | "waterfox.app"
            | "thorium.app"
            | "floorp.app"
    )
}

/// Matches a user-configured host/URL pattern against a browser address-bar URL.
///
/// Patterns without `/` match against the URL's host (so searching for a staging
/// hostname on a search engine does not accidentally trigger a Wi-Fi switch).
/// Patterns with `/` match against the normalized `host/path`.
pub fn url_matches(pattern: &str, active_url: &str) -> bool {
    let pat = normalize_url(pattern).to_ascii_lowercase();
    let url = normalize_url(active_url).to_ascii_lowercase();
    if pat.is_empty() || url.is_empty() {
        return false;
    }
    let authority = url.split(['/', '?', '#']).next().unwrap_or("");
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or(authority)
    } else {
        authority.split(':').next().unwrap_or(authority)
    };
    if let Some(suffix) = pat.strip_prefix("*.") {
        return host == suffix || host.ends_with(&format!(".{suffix}"));
    }
    if pat.contains('/') {
        let target = url.split(['?', '#']).next().unwrap_or("");
        target.starts_with(&pat)
    } else if pat.contains(':') {
        authority.contains(&pat)
    } else {
        host.contains(&pat)
    }
}

fn normalize_url(raw: &str) -> &str {
    let s = raw.trim();
    let s = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .or_else(|| s.strip_prefix("HTTPS://"))
        .or_else(|| s.strip_prefix("HTTP://"))
        .unwrap_or(s);
    let s = s.strip_prefix("www.").or_else(|| s.strip_prefix("WWW.")).unwrap_or(s);
    s.trim_end_matches('/')
}

/// Lowercases a path and replaces each run of digits and dots with `#`.
///
/// Many apps have their version in the path (`app-1.0.9\Discord.exe`), so an
/// exact comparison would break the rule on every update.
pub fn without_versions(path: &str) -> String {
    let mut result = String::with_capacity(path.len());
    let mut chars = path.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            while chars.next_if(|c| c.is_ascii_digit() || *c == '.').is_some() {}
            result.push('#');
        } else {
            result.extend(c.to_lowercase());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(app: &str) -> Config {
        Config {
            rules: vec![Rule {
                app: app.into(),
                network: "Office".into(),
                fallbacks: Vec::new(),
                url: None,
            }],
            ..Config::default()
        }
    }

    #[test]
    fn matches_regardless_of_case() {
        let config = config(r"C:\Apps\Mail.exe");
        assert_eq!(config.network_for(r"c:\apps\MAIL.EXE", None), Some("Office"));
        assert_eq!(config.network_for(r"C:\Other\Mail.exe", None), None);
    }

    #[test]
    fn still_matches_after_an_update() {
        let config = config(r"C:\Discord\app-1.0.9\Discord.exe");
        assert_eq!(config.network_for(r"C:\Discord\app-1.0.10\Discord.exe", None), Some("Office"));
        assert_eq!(config.network_for(r"C:\Discord\app-1.0.9\Update.exe", None), None);
    }

    #[test]
    fn browser_url_rules_override_fallback_by_specificity() {
        let config = Config {
            rules: vec![
                Rule {
                    app: r"C:\Program Files\Google\Chrome\Application\chrome.exe".into(),
                    network: "Home".into(),
                    fallbacks: Vec::new(),
                    url: None,
                },
                Rule {
                    app: r"C:\Program Files\Google\Chrome\Application\chrome.exe".into(),
                    network: "StagingVPN".into(),
                    fallbacks: vec!["OfficeBackup".into()],
                    url: Some("staging-portal".into()),
                },
                Rule {
                    app: r"C:\Program Files\Google\Chrome\Application\chrome.exe".into(),
                    network: "AdminNet".into(),
                    fallbacks: Vec::new(),
                    url: Some("staging-portal.example.com/admin".into()),
                },
            ],
            ..Config::default()
        };
        let chrome = r"C:\Program Files\Google\Chrome\Application\chrome.exe";
        assert_eq!(
            config.network_for(chrome, Some("https://staging-portal.example.com/home")),
            Some("StagingVPN")
        );
        assert_eq!(
            config.networks_for(chrome, Some("https://staging-portal.example.com/home")),
            Some(vec!["StagingVPN".into(), "OfficeBackup".into()])
        );
        assert_eq!(
            config.network_for(chrome, Some("https://staging-portal.example.com/admin/users")),
            Some("AdminNet")
        );
        assert_eq!(
            config.network_for(chrome, Some("https://google.com/search?q=staging-portal")),
            Some("Home")
        );
        assert_eq!(config.network_for(chrome, None), Some("Home"));
    }

    #[test]
    fn wildcard_and_browser_detection_work() {
        assert!(url_matches("*.internal.example", "https://api.internal.example/v1"));
        assert!(url_matches("*.internal.example", "https://api.internal.example:8443/v1"));
        assert!(url_matches("*.internal.example", "internal.example"));
        assert!(!url_matches("*.internal.example", "notinternal.example"));
        assert!(url_matches("localhost:3000", "http://localhost:3000/dashboard"));
        assert!(url_matches(
            "staging.example.com/admin",
            "https://staging.example.com/admin/users"
        ));
        assert!(!url_matches(
            "staging.example.com/admin",
            "https://google.com/search?q=staging.example.com/admin"
        ));
        assert!(is_browser_path(r"C:\Program Files\Google\Chrome\Application\chrome.exe"));
        assert!(is_browser_path(r"C:\Program Files\Mozilla Firefox\firefox.exe"));
        assert!(!is_browser_path(r"C:\Users\me\AppData\Local\Programs\Zed\Zed.exe"));
    }

    #[test]
    fn survives_a_round_trip_to_disk() {
        let folder = std::env::temp_dir().join(format!("switcheroo-test-{}", std::process::id()));
        let path = folder.join("config.toml");
        assert_eq!(Config::load(&path).unwrap(), Config::default());

        let saved = Config {
            periodic_check: false,
            appearance: Appearance::Dark,
            ..config(r"C:\Apps\Mail.exe")
        };
        saved.save(&path).unwrap();
        saved.save(&path).unwrap(); // overwriting works too
        assert_eq!(Config::load(&path).unwrap(), saved);

        fs::write(&path, "check_every_seconds = 60").unwrap();
        let partial = Config::load(&path).unwrap();
        assert!(partial.periodic_check);
        assert_eq!(partial.check_every_seconds, 60);
        assert_eq!(partial.appearance, Appearance::System);

        fs::write(&path, "not toml at all").unwrap();
        assert!(Config::load(&path).is_err());
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn interval_has_a_floor() {
        let config = Config { check_every_seconds: 0, ..Config::default() };
        assert_eq!(config.check_interval(), Duration::from_secs(5));
    }

    #[test]
    fn rule_priority_helpers_keep_order_and_uniqueness() {
        let mut rule = Rule {
            app: r"C:\Apps\Mail.exe".into(),
            network: "WifiA".into(),
            fallbacks: Vec::new(),
            url: None,
        };
        rule.add_fallback("WifiB".into());
        rule.add_fallback("WifiC".into());
        rule.add_fallback("WifiB".into()); // duplicate ignored
        assert_eq!(rule.networks(), vec!["WifiA", "WifiB", "WifiC"]);

        rule.move_network_up(2);
        assert_eq!(rule.networks(), vec!["WifiA", "WifiC", "WifiB"]);

        rule.move_network_up(1);
        assert_eq!(rule.networks(), vec!["WifiC", "WifiA", "WifiB"]);
        assert_eq!(rule.network, "WifiC");

        rule.set_network_at(0, "WifiB".into());
        assert_eq!(rule.networks(), vec!["WifiB", "WifiA", "WifiC"]);

        rule.remove_network_at(0);
        assert_eq!(rule.networks(), vec!["WifiA", "WifiC"]);
        assert_eq!(rule.network, "WifiA");
    }
}
