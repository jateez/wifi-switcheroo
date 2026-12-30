//! Rules, settings and switching decisions. Nothing here talks to the OS.

pub mod audit;
pub mod config;
pub mod engine;
pub mod proxy;
pub mod qr;
pub mod recents;

pub use audit::{
    AuditEntry, AuditRecord, AuditWriter, DEFAULT_AUDIT_MAX_MB, DeviceFingerprint,
    MAX_AUDIT_MAX_MB, MIN_AUDIT_MAX_MB, RecentDevice,
};

pub use config::{
    Appearance, Config, MAX_CHECK_SECONDS, MIN_CHECK_SECONDS, Rule, is_browser_path, url_matches,
    without_versions,
};
pub use engine::{Engine, Event, Network, Reason};
pub use proxy::{
    ClientConfig, Forward, HotspotRule, PinnedPort, ProxyConfig, ProxyProfile, Route, RouteMatch,
    TransparentNetworkPlan,
};
pub use qr::QrCode;
pub use recents::{RecentApp, RecentApps};
