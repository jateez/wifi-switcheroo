//! Rules, settings and switching decisions. Nothing here talks to the OS.

pub mod config;
pub mod engine;
pub mod proxy;
pub mod recents;

pub use config::{
    Appearance, Config, MAX_CHECK_SECONDS, MIN_CHECK_SECONDS, Rule, is_browser_path, url_matches,
    without_versions,
};
pub use engine::{Engine, Event, Network, Reason};
pub use proxy::{Forward, ProxyConfig, Route};
pub use recents::{RecentApp, RecentApps};
