//! Rules for the routing proxy, which picks a Wi-Fi network per connection.
//!
//! Foreground switching moves the whole PC to another network. With two Wi-Fi
//! adapters both networks can stay up, and the proxy sends each connection
//! through the right one. Nothing here touches the network itself.

use std::fmt::{self, Write as _};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::Config;
use crate::audit::{DEFAULT_AUDIT_MAX_MB, MAX_AUDIT_MAX_MB, MIN_AUDIT_MAX_MB};

/// Names that stand for all domains of a service.
const SERVICES: &[(&str, &[&str])] = &[("whatsapp", &["whatsapp.com", "whatsapp.net", "wa.me"])];

/// PostgreSQL, MySQL, SQL Server, Oracle, Redis and MongoDB.
pub const DATABASE_PORTS: [u16; 6] = [5432, 3306, 1433, 1521, 6379, 27017];

/// The address of this PC on its own mobile hotspot, and the range of the devices on it.
/// Windows uses the same ones everywhere.
pub const HOTSPOT_ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 168, 137, 1);
pub const DEFAULT_HOTSPOT_PROXY: &str = "192.168.137.1:8899";
const HOTSPOT_DEVICES: Cidr =
    Cidr { address: IpAddr::V4(Ipv4Addr::new(192, 168, 137, 0)), prefix: 24 };

/// A named snapshot of `ProxyConfig` for quick switching between locations or SSID sets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyProfile {
    pub name: String,
    pub proxy: ProxyConfig,
}

/// Client-side per-SSID hotspot proxy automation for Windows devices connecting to a
/// Wi-Fi Switcheroo hotspot. Turns Windows proxy ON only while joined to a listed SSID
/// and restores Direct internet the instant you disconnect.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientConfig {
    pub enabled: bool,
    /// Also manage user-level HTTP_PROXY / HTTPS_PROXY / NO_PROXY env vars for CLI tools.
    pub cli_env: bool,
    #[serde(rename = "hotspot", skip_serializing_if = "Vec::is_empty")]
    pub hotspots: Vec<HotspotRule>,
}

/// Pairs one hotspot Wi-Fi SSID with the host's proxy address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotspotRule {
    pub ssid: String,
    /// Host proxy address as `host:port`, e.g. `192.168.137.1:8899`.
    pub proxy: String,
    /// When true, configure Windows Automatic Proxy (`http://<proxy>/proxy.pac`) instead
    /// of Manual HTTP/HTTPS proxy. Manual mode works for both browsers and desktop apps.
    #[serde(default)]
    pub use_pac: bool,
}

impl ClientConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Returns the matching hotspot rule if client mode is enabled and any connected
    /// Wi-Fi SSID matches a configured hotspot (case-insensitive).
    pub fn matching(&self, connected: &[String]) -> Option<&HotspotRule> {
        if !self.enabled {
            return None;
        }
        self.hotspots.iter().find(|rule| {
            connected.iter().any(|ssid| ssid.trim().eq_ignore_ascii_case(rule.ssid.trim()))
        })
    }

    pub fn add_hotspot(&mut self, ssid: String, proxy: &str) -> Result<(), String> {
        let ssid = ssid.trim().to_owned();
        if ssid.is_empty() {
            return Err("Pick or enter a hotspot Wi-Fi name.".into());
        }
        if self.hotspots.iter().any(|h| h.ssid.eq_ignore_ascii_case(&ssid)) {
            return Err(format!("`{ssid}` is already in the hotspot list."));
        }
        let proxy = validate_proxy_endpoint(proxy)?;
        self.hotspots.insert(0, HotspotRule { ssid, proxy, use_pac: false });
        Ok(())
    }

    pub fn set_hotspot_proxy(&mut self, index: usize, proxy: &str) -> Result<(), String> {
        let validated = validate_proxy_endpoint(proxy)?;
        if let Some(rule) = self.hotspots.get_mut(index) {
            rule.proxy = validated;
        }
        Ok(())
    }

    pub fn to_toml_snippet(&self) -> Result<String, String> {
        #[derive(Serialize)]
        struct Wrapper<'a> {
            client: &'a ClientConfig,
        }
        toml::to_string_pretty(&Wrapper { client: self }).map_err(|e| e.to_string())
    }

    pub fn from_toml_snippet(text: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Wrapper {
            client: ClientConfig,
        }
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("Clipboard is empty. Copy a [client] TOML snippet first.".into());
        }
        let mut parsed = match toml::from_str::<Wrapper>(trimmed) {
            Ok(wrapper) => wrapper.client,
            Err(wrapped_err) => toml::from_str::<ClientConfig>(trimmed)
                .map_err(|_| format!("Invalid TOML: {wrapped_err}"))?,
        };
        for rule in &mut parsed.hotspots {
            rule.ssid = rule.ssid.trim().to_owned();
            if rule.ssid.is_empty() {
                return Err("Every hotspot entry needs a Wi-Fi SSID.".into());
            }
            rule.proxy = validate_proxy_endpoint(&rule.proxy)?;
        }
        Ok(parsed)
    }
}

fn validate_proxy_endpoint(raw: &str) -> Result<String, String> {
    let text = raw.trim();
    let stripped = text
        .strip_prefix("http://")
        .or_else(|| text.strip_prefix("https://"))
        .or_else(|| text.strip_prefix("HTTP://"))
        .or_else(|| text.strip_prefix("HTTPS://"))
        .unwrap_or(text);
    let authority = stripped.split(['/', '?', '#']).next().unwrap_or("");
    let (host, port) = split_host(authority, None)
        .ok_or("Enter a proxy host and port, like 192.168.137.1:8899.")?;
    check_host(&host)?;
    if port == 0 {
        return Err("Port 0 does not exist.".into());
    }
    Ok(format!("{host}:{port}"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxyConfig {
    pub enabled: bool,
    /// Only this PC can connect by default. Use `0.0.0.0:8899` plus `clients` for other devices.
    pub listen: SocketAddr,
    /// Other devices that may use the proxy, as addresses or ranges such as
    /// `192.168.137.0/24`. This PC always may.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub clients: Vec<Cidr>,
    /// Network for everything without a rule. When omitted, Windows chooses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_network: Option<String>,
    #[serde(rename = "route", skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<Route>,
    #[serde(rename = "port", skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<PinnedPort>,
    #[serde(rename = "forward", skip_serializing_if = "Vec::is_empty")]
    pub forwards: Vec<Forward>,
    /// Write a size-bounded JSONL audit log of proxy connections and connected device fingerprints.
    #[serde(default, skip_serializing_if = "is_false")]
    pub audit_log: bool,
    /// Maximum total disk budget in MB (1..=50) across the active audit log and its `.1` backup.
    #[serde(default = "default_audit_max_mb", skip_serializing_if = "is_default_audit_max_mb")]
    pub audit_max_mb: u32,
    /// Domains, wildcards, or IP ranges blocked by the proxy (HTTP 403 / SOCKS deny).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_hosts: Vec<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn default_audit_max_mb() -> u32 {
    DEFAULT_AUDIT_MAX_MB
}

fn is_default_audit_max_mb(value: &u32) -> bool {
    *value == DEFAULT_AUDIT_MAX_MB
}

/// Extracted L3 IPv4 routes and Split-DNS domains for one secondary Wi-Fi network,
/// derived purely from the user's configured `[[proxy.route]]` rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransparentNetworkPlan {
    pub network: String,
    /// IPv4 CIDR prefixes (e.g. `10.20.0.0/16` or `203.0.113.5/32`) to route via this adapter.
    pub prefixes: Vec<String>,
    /// NRPT Split-DNS namespaces (`.example.com` for wildcards, `api.example.com` for exact hosts).
    pub nrpt_namespaces: Vec<String>,
    /// Exact non-wildcard hostnames whose A records should also get `/32` routes via this adapter.
    pub exact_hosts: Vec<String>,
}

/// An extra HTTP and SOCKS5 proxy port pinned to one saved Wi-Fi network.
///
/// Useful for API clients, CLI tools, or apps on other devices that have their
/// own proxy setting and need every request to go through one network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedPort {
    pub listen: SocketAddr,
    pub network: String,
}

/// Result of testing a destination against the proxy's routes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteMatch {
    pub host: String,
    pub port: u16,
    pub network: Option<String>,
    /// Short explanation such as `"matched *.dev.example.com"`, `"default"`, or `"Windows decides"`.
    pub reason: String,
}

/// Sends some destinations through one saved Wi-Fi network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    /// Domains (subdomains included), addresses, ranges such as `10.20.0.0/16`, or the
    /// name of a service such as `whatsapp`. Any destination when empty.
    ///
    /// Addresses and ranges only match when the client asks for an address, not a name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
    /// Any port when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<u16>,
    pub network: String,
}

/// A port on this PC that leads to one destination, for programs without proxy
/// support such as most database tools.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forward {
    pub listen: SocketAddr,
    /// Destination as `host:port`.
    pub to: String,
    /// When omitted, the routes decide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
}

impl Forward {
    pub fn target(&self) -> Option<(String, u16)> {
        split_host(self.to.trim(), None)
    }

    pub fn set_target(&mut self, text: &str) -> Result<(), String> {
        let text = text.trim();
        let (host, port) =
            split_host(text, None).ok_or("Enter a server and a port, like db.example.com:5432.")?;
        check_host(&host)?;
        if port == 0 {
            return Err("Port 0 does not exist.".into());
        }
        self.to = text.to_owned();
        Ok(())
    }
}

/// Text as typed in the settings window. Errors are shown there as they are.
impl Route {
    pub fn new(targets: &str, network: String) -> Result<Self, String> {
        let mut route = Self { hosts: Vec::new(), ports: Vec::new(), network };
        route.set_targets(targets)?;
        Ok(route)
    }

    /// Everything this route matches, in the form that `set_targets` reads.
    pub fn targets(&self) -> String {
        self.target_list().join(", ")
    }

    pub fn target_list(&self) -> Vec<String> {
        let ports = self.ports.iter().map(|port| format!(":{port}"));
        self.hosts.iter().cloned().chain(ports).collect()
    }

    /// Removes one item of `target_list`, unless it is the last one.
    pub fn remove_target(&mut self, index: usize) {
        if self.hosts.len() + self.ports.len() < 2 {
            return;
        }
        if index < self.hosts.len() {
            self.hosts.remove(index);
        } else if index - self.hosts.len() < self.ports.len() {
            self.ports.remove(index - self.hosts.len());
        }
    }

    /// Reads sites, web addresses, IP addresses, ranges and ports (`:5432`).
    pub fn set_targets(&mut self, text: &str) -> Result<(), String> {
        let (mut hosts, mut ports) = (Vec::<String>::new(), Vec::<u16>::new());
        let items: Vec<&str> = split_list(text).collect();
        for &item in &items {
            let digits = item.strip_prefix(':').unwrap_or(item);
            if digits.chars().all(|c| c.is_ascii_digit()) {
                ports.push(read_port(digits)?);
                continue;
            }
            if let Ok(range) = item.parse::<Cidr>() {
                hosts.push(range.to_string());
                continue;
            }
            // People paste whole web addresses, but routes only see the host.
            let address = item.split_once("://").map_or(item, |(_, rest)| rest);
            let end = address.find(['/', '?', '#']).unwrap_or(address.len());
            let (host, port) = match address[..end].split_once(':') {
                Some((host, port)) => (host, Some(read_port(port)?)),
                None => (&address[..end], None),
            };
            if address[end..].starts_with('/')
                && host.parse::<IpAddr>().is_ok()
                && item.starts_with(host)
            {
                return Err(format!("`{item}` is not a valid range. Use one like 10.0.0.0/8."));
            }
            if let Some(port) = port {
                // Ports count for all hosts of a route, which is not what this looks like.
                if items.len() > 1 {
                    return Err(format!("Put `{item}` in its own route, because it has a port."));
                }
                ports.push(port);
            }
            check_host(host)?;
            hosts.push(host.to_ascii_lowercase());
        }
        if hosts.is_empty() && ports.is_empty() {
            return Err("Enter a site, an IP address or a port.".into());
        }
        let mut seen = Vec::new();
        hosts.retain(|host| {
            !seen.contains(host) && {
                seen.push(host.clone());
                true
            }
        });
        ports.sort_unstable();
        ports.dedup();
        (self.hosts, self.ports) = (hosts, ports);
        Ok(())
    }
}

fn split_list(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c == ',' || c == ';' || c.is_whitespace()).filter(|item| !item.is_empty())
}

fn read_port(text: &str) -> Result<u16, String> {
    match text.parse() {
        Ok(port) if port > 0 => Ok(port),
        _ => Err(format!("`{text}` is not a port. Ports go from 1 to 65535.")),
    }
}

/// A name with an optional `*.` in front, or an IPv4 address.
fn check_host(host: &str) -> Result<(), String> {
    let name = host.strip_prefix("*.").unwrap_or(host).trim_end_matches('.');
    let is_valid = !name.is_empty()
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        });
    if !is_valid {
        return Err(format!("`{host}` is not a site or an IP address."));
    }
    let looks_like_address = name.split('.').all(|l| l.chars().all(|c| c.is_ascii_digit()));
    if looks_like_address && name.parse::<Ipv4Addr>().is_err() {
        return Err(format!("`{host}` is not a complete IP address."));
    }
    Ok(())
}

/// An address range. A single address is a range of one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Cidr {
    address: IpAddr,
    prefix: u8,
}

impl Cidr {
    fn bits(address: IpAddr) -> (u128, u8) {
        match address {
            // Moved to the top, so both kinds compare from the first bit.
            IpAddr::V4(a) => (u128::from(a.to_bits()) << 96, 32),
            IpAddr::V6(a) => (a.to_bits(), 128),
        }
    }

    pub fn contains(&self, address: IpAddr) -> bool {
        let ((mine, size), (other, other_size)) =
            (Self::bits(self.address), Self::bits(address.to_canonical()));
        let difference = mine ^ other;
        size == other_size && difference.leading_zeros() >= u32::from(self.prefix)
    }

    /// True for `/0` ranges (`0.0.0.0/0` or `::/0`) that would expose the proxy to everyone.
    pub fn is_wildcard(&self) -> bool {
        self.prefix == 0
    }
}

impl FromStr for Cidr {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let bad = || format!("`{text}` is not an address or a range like 192.168.137.0/24");
        let (address, prefix) = match text.trim().split_once('/') {
            Some((address, prefix)) => (address, Some(prefix)),
            None => (text.trim(), None),
        };
        let address = address.parse::<IpAddr>().map_err(|_| bad())?.to_canonical();
        let (_, size) = Self::bits(address);
        let prefix = prefix.map_or(Ok(size), |p| p.parse().map_err(|_| bad()))?;
        if prefix > size { Err(bad()) } else { Ok(Self { address, prefix }) }
    }
}

impl TryFrom<String> for Cidr {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

impl fmt::Display for Cidr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.prefix == Self::bits(self.address).1 {
            write!(f, "{}", self.address)
        } else {
            write!(f, "{}/{}", self.address, self.prefix)
        }
    }
}

impl From<Cidr> for String {
    fn from(range: Cidr) -> Self {
        range.to_string()
    }
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            listen: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8899),
            clients: Vec::new(),
            default_network: None,
            routes: Vec::new(),
            ports: Vec::new(),
            forwards: Vec::new(),
            audit_log: false,
            audit_max_mb: DEFAULT_AUDIT_MAX_MB,
            blocked_hosts: Vec::new(),
        }
    }
}

impl ProxyConfig {
    pub fn is_shared(&self) -> bool {
        !self.listen.ip().is_loopback()
    }

    fn bind_ip(&self) -> IpAddr {
        if self.is_shared() { Ipv4Addr::UNSPECIFIED.into() } else { Ipv4Addr::LOCALHOST.into() }
    }

    pub fn clients_text(&self) -> String {
        self.clients.iter().map(Cidr::to_string).collect::<Vec<_>>().join(", ")
    }

    pub fn set_clients(&mut self, text: &str) -> Result<(), String> {
        let mut clients = Vec::new();
        for item in split_list(text) {
            let range = item.parse::<Cidr>()?;
            if range.is_wildcard() {
                return Err(
                    "Wildcard ranges (0.0.0.0/0 or ::/0) are not allowed. Use a specific IP or hotspot range like 192.168.137.0/24."
                        .into(),
                );
            }
            if !clients.contains(&range) {
                clients.push(range);
            }
        }
        self.clients = clients;
        Ok(())
    }

    /// Opens the proxy, pinned ports and forwards to other devices, or closes them.
    /// Keeps the allowed list for next time.
    pub fn set_shared(&mut self, shared: bool) {
        let address: IpAddr =
            if shared { Ipv4Addr::UNSPECIFIED.into() } else { Ipv4Addr::LOCALHOST.into() };
        self.listen.set_ip(address);
        for pinned in &mut self.ports {
            pinned.listen.set_ip(address);
        }
        for forward in &mut self.forwards {
            forward.listen.set_ip(address);
        }
        if shared && self.clients.is_empty() {
            self.clients.push(HOTSPOT_DEVICES);
        }
    }

    /// Adds a dedicated HTTP/SOCKS5 proxy port pinned to `network`.
    pub fn add_pinned_port(&mut self, network: String) -> Result<(), String> {
        let first = self.listen.port().saturating_add(1).max(1024);
        let free = (first..=u16::MAX).chain(1024..first).find(|port| !self.uses_port(*port));
        let port = free.ok_or("All ports are in use.")?;
        let listen = SocketAddr::new(self.bind_ip(), port);
        self.ports.insert(0, PinnedPort { listen, network });
        Ok(())
    }

    pub fn set_pinned_port(&mut self, index: usize, text: &str) -> Result<(), String> {
        let port = read_port(text.trim())?;
        let Some(pinned) = self.ports.get(index) else { return Ok(()) };
        if pinned.listen.port() == port {
            return Ok(());
        }
        if self.uses_port(port) {
            return Err(format!("Port {port} is already used here."));
        }
        self.ports[index].listen.set_port(port);
        Ok(())
    }

    /// Adds a forward on a port of this PC that resembles the original one.
    pub fn add_forward(&mut self, to: &str, network: String) -> Result<(), String> {
        let listen = SocketAddr::new(self.bind_ip(), 0);
        let mut forward = Forward { listen, to: String::new(), network: Some(network) };
        forward.set_target(to)?;
        let (_, port) = forward.target().ok_or("Enter a server and a port.")?;
        let first = if port < 10_000 { 10_000 + port } else { port };
        let free = (first..=u16::MAX).chain(10_000..first).find(|port| !self.uses_port(*port));
        forward.listen.set_port(free.ok_or("All ports are in use.")?);
        self.forwards.insert(0, forward);
        Ok(())
    }

    pub fn set_forward_port(&mut self, index: usize, text: &str) -> Result<(), String> {
        let port = read_port(text.trim())?;
        let Some(forward) = self.forwards.get(index) else { return Ok(()) };
        if forward.listen.port() == port {
            return Ok(());
        }
        if self.uses_port(port) {
            return Err(format!("Port {port} is already used here."));
        }
        self.forwards[index].listen.set_port(port);
        Ok(())
    }

    fn uses_port(&self, port: u16) -> bool {
        self.listen.port() == port
            || self.ports.iter().any(|p| p.listen.port() == port)
            || self.forwards.iter().any(|f| f.listen.port() == port)
    }

    pub fn audit_max_bytes(&self) -> u64 {
        u64::from(self.audit_max_mb.clamp(MIN_AUDIT_MAX_MB, MAX_AUDIT_MAX_MB)) * 1024 * 1024
    }

    /// Builds a generic, config-driven L3 + Split-DNS routing plan for every secondary Wi-Fi
    /// network referenced in `routes` (excluding `default_network`, which already owns `0.0.0.0/0`).
    pub fn transparent_plan(&self) -> Vec<TransparentNetworkPlan> {
        let mut plans: Vec<TransparentNetworkPlan> = Vec::new();
        for route in &self.routes {
            if self.default_network.as_deref() == Some(route.network.as_str()) {
                continue;
            }
            let plan = if let Some(existing) = plans.iter_mut().find(|p| p.network == route.network)
            {
                existing
            } else {
                plans.push(TransparentNetworkPlan {
                    network: route.network.clone(),
                    prefixes: Vec::new(),
                    nrpt_namespaces: Vec::new(),
                    exact_hosts: Vec::new(),
                });
                plans.last_mut().unwrap()
            };
            for raw in &route.hosts {
                let item = raw.trim().trim_end_matches('.').to_ascii_lowercase();
                if item.is_empty() {
                    continue;
                }
                if let Ok(cidr) = item.parse::<Cidr>() {
                    if let IpAddr::V4(ip) = cidr.address
                        && !cidr.is_wildcard()
                    {
                        let mask = u32::MAX.checked_shl(32 - u32::from(cidr.prefix)).unwrap_or(0);
                        let net = Ipv4Addr::from_bits(ip.to_bits() & mask);
                        let prefix = format!("{net}/{}", cidr.prefix);
                        if !plan.prefixes.contains(&prefix) {
                            plan.prefixes.push(prefix);
                        }
                    }
                    continue;
                }
                if let Some(suffix) = item.strip_prefix("*.") {
                    if !suffix.is_empty() && suffix.contains('.') {
                        let ns = format!(".{suffix}");
                        if !plan.nrpt_namespaces.contains(&ns) {
                            plan.nrpt_namespaces.push(ns);
                        }
                    }
                } else if item.contains('.') {
                    if !plan.nrpt_namespaces.contains(&item) {
                        plan.nrpt_namespaces.push(item.clone());
                    }
                    if !plan.exact_hosts.contains(&item) {
                        plan.exact_hosts.push(item);
                    }
                }
            }
        }
        plans.retain(|p| !p.prefixes.is_empty() || !p.nrpt_namespaces.is_empty());
        plans
    }

    /// Returns the matching block rule if `host` is restricted.
    pub fn blocked_match(&self, host: &str) -> Option<&str> {
        let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
        self.blocked_hosts
            .iter()
            .find(|pattern| matched(pattern, &host).is_some())
            .map(String::as_str)
    }

    pub fn blocked_text(&self) -> String {
        self.blocked_hosts.join(", ")
    }

    pub fn set_blocked(&mut self, text: &str) -> Result<(), String> {
        let mut hosts = Vec::new();
        for item in split_list(text) {
            if let Ok(range) = item.parse::<Cidr>() {
                let normalized = range.to_string();
                if !hosts.contains(&normalized) {
                    hosts.push(normalized);
                }
                continue;
            }
            let address = item.split_once("://").map_or(item, |(_, rest)| rest);
            let end = address.find(['/', '?', '#', ':']).unwrap_or(address.len());
            let host = &address[..end];
            check_host(host)?;
            let lower = host.to_ascii_lowercase();
            if !hosts.contains(&lower) {
                hosts.push(lower);
            }
        }
        self.blocked_hosts = hosts;
        Ok(())
    }

    pub fn allows(&self, client: IpAddr) -> bool {
        let client = client.to_canonical();
        client.is_loopback() || self.clients.iter().any(|range| range.contains(client))
    }

    /// The network of the most specific route for this destination.
    fn network_for(&self, host: &str, port: u16) -> Option<&str> {
        self.best_route(host, port).map(|(route, _)| route.network.as_str())
    }

    fn best_route(&self, host: &str, port: u16) -> Option<(&Route, String)> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.routes
            .iter()
            // `max_by_key` returns the last of equals; the first rule should win.
            .rev()
            .filter_map(|route| {
                let (score, matched_by) = route.matched_detail(&host, port)?;
                Some((score, route, matched_by))
            })
            .max_by_key(|(score, _, _)| *score)
            .map(|(_, route, matched_by)| (route, matched_by))
    }

    /// Explains which Wi-Fi network a user-typed URL, domain, IP, or `host:port` will use.
    pub fn explain(&self, input: &str) -> Option<RouteMatch> {
        let raw = input.trim();
        if raw.is_empty() {
            return None;
        }
        let (default_port, after_scheme) = match raw.split_once("://") {
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => (80u16, rest),
            Some((_, rest)) => (443u16, rest),
            None => (443u16, raw),
        };
        let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("").trim();
        let (host, port) = split_host(authority, Some(default_port))?;
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty() {
            return None;
        }
        if let Some(pattern) = self.blocked_match(&host) {
            return Some(RouteMatch {
                host,
                port,
                network: None,
                reason: format!("blocked by {pattern}"),
            });
        }
        if let Some((route, matched_by)) = self.best_route(&host, port) {
            return Some(RouteMatch {
                host,
                port,
                network: Some(route.network.clone()),
                reason: format!("matched {matched_by}"),
            });
        }
        match &self.default_network {
            Some(network) => Some(RouteMatch {
                host,
                port,
                network: Some(network.clone()),
                reason: "default network".into(),
            }),
            None => {
                Some(RouteMatch { host, port, network: None, reason: "Windows decides".into() })
            }
        }
    }

    /// Replaces every reference to `from` with `to` across default network, routes,
    /// pinned ports, and port forwards — handy when moving to a location with different SSIDs.
    pub fn remap_network(&mut self, from: &str, to: &str) -> usize {
        if from == to || to.trim().is_empty() {
            return 0;
        }
        let mut changed = 0;
        if self.default_network.as_deref() == Some(from) {
            self.default_network = Some(to.to_owned());
            changed += 1;
        }
        for route in &mut self.routes {
            if route.network == from {
                route.network = to.to_owned();
                changed += 1;
            }
        }
        for pinned in &mut self.ports {
            if pinned.network == from {
                pinned.network = to.to_owned();
                changed += 1;
            }
        }
        for forward in &mut self.forwards {
            if forward.network.as_deref() == Some(from) {
                forward.network = Some(to.to_owned());
                changed += 1;
            }
        }
        changed
    }

    /// A script that tells other devices which destinations go to the proxy at `address`.
    ///
    /// Without `everything`, destinations without a route stay outside the proxy.
    /// Routes with only ports are left out: browsers do not connect to databases.
    /// When served to remote devices (non-loopback), guards with `myIpAddress()` so a
    /// cached PAC script immediately falls back to DIRECT after leaving the hotspot.
    pub fn pac(&self, address: SocketAddr, everything: bool) -> String {
        let mut script = format!(
            "function FindProxyForURL(url, host) {{\n  \
             var proxy = \"PROXY {address}\";\n  \
             host = host.toLowerCase();\n  \
             if (isPlainHostName(host) || host == \"127.0.0.1\" || host == \"{}\") return \"DIRECT\";\n",
            address.ip()
        );
        if let IpAddr::V4(ip) = address.ip()
            && !ip.is_loopback()
        {
            let [a, b, c, _] = ip.octets();
            let _ = writeln!(
                script,
                "  if (!isInNet(myIpAddress(), \"{a}.{b}.{c}.0\", \"255.255.255.0\")) return \"DIRECT\";"
            );
        }
        for pattern in self.routes.iter().flat_map(|route| &route.hosts) {
            let pattern = pattern.trim().trim_end_matches('.').to_ascii_lowercase();
            if let Ok(range) = pattern.parse::<Cidr>() {
                if let IpAddr::V4(start) = range.address {
                    let mask = u32::MAX.checked_shl(32 - u32::from(range.prefix)).unwrap_or(0);
                    let network = Ipv4Addr::from_bits(start.to_bits() & mask);
                    let _ = writeln!(
                        script,
                        "  if (/^[0-9.]+$/.test(host) && isInNet(host, \"{network}\", \"{}\")) return proxy;",
                        Ipv4Addr::from_bits(mask)
                    );
                }
                continue;
            }
            for domain in domains(&pattern) {
                // Anything else is not a domain, and must not end up inside the script.
                if !domain.is_empty()
                    && domain.chars().all(|c| c.is_ascii_alphanumeric() || "-._".contains(c))
                {
                    let _ = writeln!(
                        script,
                        "  if (host == \"{domain}\" || dnsDomainIs(host, \".{domain}\")) return proxy;"
                    );
                }
            }
        }
        script.push_str(if everything {
            "  return proxy;\n}\n"
        } else {
            "  return \"DIRECT\";\n}\n"
        });
        script
    }

    /// Exports this proxy configuration as a ready-to-share `[proxy]` TOML block.
    pub fn to_toml_snippet(&self) -> Result<String, String> {
        #[derive(Serialize)]
        struct Wrapper<'a> {
            proxy: &'a ProxyConfig,
        }
        toml::to_string_pretty(&Wrapper { proxy: self }).map_err(|e| e.to_string())
    }

    /// Parses a pasted TOML snippet — either a `[proxy]` section (or full config file)
    /// or bare proxy fields — and validates its targets and ports.
    pub fn from_toml_snippet(text: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Wrapper {
            proxy: ProxyConfig,
        }
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("Clipboard is empty. Copy a [proxy] TOML snippet first.".into());
        }
        let parsed = match toml::from_str::<Wrapper>(trimmed) {
            Ok(wrapper) => wrapper.proxy,
            Err(wrapped_err) => toml::from_str::<ProxyConfig>(trimmed)
                .map_err(|_| format!("Invalid TOML: {wrapped_err}"))?,
        };
        if parsed.listen.port() == 0 {
            return Err("Proxy listen port cannot be 0.".into());
        }
        if parsed.clients.iter().any(Cidr::is_wildcard) {
            return Err(
                "Wildcard clients (0.0.0.0/0 or ::/0) are not allowed. Use a specific IP or hotspot range like 192.168.137.0/24."
                    .into(),
            );
        }
        for pinned in &parsed.ports {
            if pinned.listen.port() == 0 {
                return Err("Dedicated port cannot be 0.".into());
            }
            if pinned.network.trim().is_empty() {
                return Err("Every dedicated port must name a Wi-Fi network.".into());
            }
        }
        for forward in &parsed.forwards {
            if forward.listen.port() == 0 {
                return Err("Port forward listen port cannot be 0.".into());
            }
            let Some((_, port)) = forward.target() else {
                return Err(format!("Forward target `{}` must be host:port.", forward.to));
            };
            if port == 0 {
                return Err(format!("Forward target `{}` has port 0.", forward.to));
            }
        }
        Ok(parsed)
    }

    /// A lightweight offline-ready setup page served at `/` on the proxy port so phones
    /// and other computers can copy proxy addresses and follow quick OS setup steps.
    pub fn setup_page(&self, address: SocketAddr) -> String {
        let host = address.ip();
        let port = address.port();
        let pac_url = format!("http://{address}/proxy.pac");
        let proxy_addr = address.to_string();

        let mut pinned_html = String::new();
        for pinned in &self.ports {
            let addr = format!("{host}:{}", pinned.listen.port());
            let net = escape_html(&pinned.network);
            let _ = write!(
                pinned_html,
                "<div class=\"row\"><div><div class=\"lbl\">{net}</div>\
                 <div class=\"sub\">Dedicated HTTP / SOCKS5 port</div></div>\
                 <button class=\"copy\" data-copy=\"{addr}\"><code>{addr}</code><span>Copy</span></button></div>"
            );
        }

        let mut forwards_html = String::new();
        for fwd in &self.forwards {
            let addr = format!("{host}:{}", fwd.listen.port());
            let to = escape_html(&fwd.to);
            let via = fwd
                .network
                .as_deref()
                .map(|n| format!(" via {}", escape_html(n)))
                .unwrap_or_default();
            let _ = write!(
                forwards_html,
                "<div class=\"row\"><div><div class=\"lbl\">{to}</div>\
                 <div class=\"sub\">Direct TCP port forward{via}</div></div>\
                 <button class=\"copy\" data-copy=\"{addr}\"><code>{addr}</code><span>Copy</span></button></div>"
            );
        }

        let pinned_card = if pinned_html.is_empty() {
            String::new()
        } else {
            format!(
                "<h2>Dedicated network ports</h2>\
                 <p class=\"hint\">Point API clients or individual apps at one of these ports to pin all their traffic to a single Wi-Fi network.</p>\
                 <div class=\"card\">{pinned_html}</div>"
            )
        };
        let forwards_card = if forwards_html.is_empty() {
            String::new()
        } else {
            format!(
                "<h2>Port forwards</h2>\
                 <p class=\"hint\">Connect database or TCP tools directly to these addresses — no proxy support needed.</p>\
                 <div class=\"card\">{forwards_html}</div>"
            )
        };

        format!(
            r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Wi-Fi Switcheroo — Device Setup</title>
<style>
:root{{--bg:#fafafa;--card:#fff;--sub:#f4f4f5;--b:#111;--d:#e4e4e7;--t:#0a0a0a;--m:#52525b;--ok:#059669}}
@media(prefers-color-scheme:dark){{:root{{--bg:#0a0a0a;--card:#121214;--sub:#1b1b1f;--b:#46464f;--d:#242429;--t:#fafafa;--m:#a1a1aa;--ok:#22c55e}}}}
*{{box-sizing:border-box}}
body{{margin:0;padding:24px 16px 48px;background:var(--bg);color:var(--t);font:14px/1.5 -apple-system,BlinkMacSystemFont,"Segoe UI",Inter,sans-serif}}
main{{max-width:600px;margin:0 auto}}
h1{{margin:0 0 4px;font-size:20px}}
h2{{margin:22px 0 6px;font-size:15px}}
.hint{{margin:0 0 10px;font-size:12px;color:var(--m)}}
.card{{background:var(--card);border:1px solid var(--b);border-radius:6px;box-shadow:3px 3px 0 var(--b);overflow:hidden}}
.row{{display:flex;align-items:center;justify-content:space-between;gap:12px;padding:12px 14px;flex-wrap:wrap}}
.row+.row{{border-top:1px solid var(--d)}}
.lbl{{font-weight:600}}
.sub{{font-size:12px;color:var(--m)}}
button.copy{{display:inline-flex;align-items:center;gap:8px;padding:7px 10px;background:var(--sub);color:var(--t);border:1px solid var(--b);border-radius:5px;cursor:pointer;font:inherit;font-size:12px;font-weight:500}}
button.copy span{{color:var(--m)}}
button.copy.ok{{border-color:var(--ok);color:var(--ok)}}
button.copy.ok span{{color:var(--ok)}}
code{{font-family:ui-monospace,SFMono-Regular,Consolas,monospace;font-size:12px;word-break:break-all}}
.tabs{{display:flex;gap:4px;padding:4px;background:var(--sub);border:1px solid var(--b);border-radius:6px;margin-bottom:10px}}
.tab{{flex:1;padding:6px 8px;border:0;border-radius:4px;background:transparent;color:var(--m);font:inherit;font-size:12px;font-weight:600;cursor:pointer}}
.tab.on{{background:var(--t);color:var(--bg)}}
.panel{{display:none;padding:14px}}
.panel.on{{display:block}}
ol{{margin:0;padding-left:18px}}
li+li{{margin-top:6px}}
</style>
</head>
<body>
<main>
<h1>Wi-Fi Switcheroo</h1>
<p class="hint">Route sites, apps and services across multiple Wi-Fi networks from this device.</p>

<h2>Proxy addresses</h2>
<div class="card">
  <div class="row">
    <div><div class="lbl">Manual HTTP / SOCKS5 proxy</div><div class="sub">Recommended for all apps, Store apps, CLIs &amp; desktop messengers (Host <code>{host}</code>, Port <code>{port}</code>)</div></div>
    <button class="copy" data-copy="{proxy_addr}"><code>{proxy_addr}</code><span>Copy</span></button>
  </div>
  <div class="row">
    <div><div class="lbl">Automatic proxy (PAC)</div><div class="sub">Browser-focused auto-config (falls back to Direct off this hotspot)</div></div>
    <button class="copy" data-copy="{pac_url}"><code>{pac_url}</code><span>Copy</span></button>
  </div>
</div>

{pinned_card}
{forwards_card}

<h2>Quick setup by device</h2>
<div class="tabs">
  <button class="tab on" data-tab="ios">iOS</button>
  <button class="tab" data-tab="android">Android</button>
  <button class="tab" data-tab="macos">macOS</button>
  <button class="tab" data-tab="windows">Windows</button>
</div>
<div class="card">
  <div class="panel on" id="p-ios"><ol>
    <li>Open <strong>Settings &rarr; Wi-Fi</strong> and tap the <strong>(i)</strong> icon next to this hotspot (settings apply only to this SSID).</li>
    <li>Scroll to <strong>Configure Proxy</strong> &rarr; select <strong>Manual</strong>, enter Server <code>{host}</code> and Port <code>{port}</code>, then tap <strong>Save</strong>.</li>
    <li>Or choose <strong>Automatic</strong> and paste <code>{pac_url}</code> for browser-only routing.</li>
    <li>For UDP voice/video calls, use a SOCKS5-capable tunnel app pointed at <code>{proxy_addr}</code>.</li>
  </ol></div>
  <div class="panel" id="p-android"><ol>
    <li>Open <strong>Settings &rarr; Network &amp; internet &rarr; Internet</strong> and tap the gear icon for this hotspot (settings apply only to this SSID).</li>
    <li>Tap <strong>Edit (pencil) &rarr; Advanced &rarr; Proxy</strong> &rarr; choose <strong>Manual</strong>, enter Hostname <code>{host}</code> and Port <code>{port}</code>, then tap <strong>Save</strong>.</li>
    <li>Or choose <strong>Proxy Auto-Config</strong> and paste <code>{pac_url}</code> for browser-only routing.</li>
    <li>For UDP voice/video calls or per-app routing, use a SOCKS5 tunnel app pointed at <code>{proxy_addr}</code>.</li>
  </ol></div>
  <div class="panel" id="p-macos"><ol>
    <li>Open <strong>System Settings &rarr; Wi-Fi &rarr; Details&hellip; &rarr; Proxies</strong> (saved per Wi-Fi network).</li>
    <li>Enable <strong>Web Proxy (HTTP)</strong> and <strong>Secure Web Proxy (HTTPS)</strong> with Server <code>{host}</code> and Port <code>{port}</code>, then click <strong>OK</strong>.</li>
    <li>Or enable <strong>Auto proxy configuration</strong> with <code>{pac_url}</code>. For CLI tools, export <code>HTTP_PROXY=http://{proxy_addr}</code> and <code>HTTPS_PROXY=http://{proxy_addr}</code>.</li>
  </ol></div>
  <div class="panel" id="p-windows"><ol>
    <li><strong>Recommended (automatic per-SSID):</strong> Open <strong>Wi-Fi Switcheroo &rarr; Hotspot Client</strong> on this PC, enable it, and pair this hotspot SSID. Windows proxy &amp; optional CLI env vars will turn on only on this hotspot and restore Direct automatically everywhere else.</li>
    <li><strong>Manual (without installing):</strong> Open <strong>Settings &rarr; Network &amp; internet &rarr; Proxy &rarr; Manual proxy setup</strong>, set <code>{host}</code> port <code>{port}</code>, and turn it off when leaving this hotspot.</li>
    <li>For browsers only, use <strong>Use setup script</strong> with <code>{pac_url}</code> (automatically falls back to Direct when off this hotspot).</li>
  </ol></div>
</div>
</main>
<script>
document.querySelectorAll('button.copy').forEach(b=>b.onclick=()=>{{
  const v=b.dataset.copy;
  if(navigator.clipboard)navigator.clipboard.writeText(v);
  else{{const i=document.createElement('textarea');i.value=v;document.body.appendChild(i);i.select();document.execCommand('copy');i.remove()}}
  b.classList.add('ok');b.querySelector('span').textContent='Copied';
  setTimeout(()=>{{b.classList.remove('ok');b.querySelector('span').textContent='Copy'}},1600);
}});
document.querySelectorAll('.tab').forEach(t=>t.onclick=()=>{{
  document.querySelectorAll('.tab,.panel').forEach(e=>e.classList.remove('on'));
  t.classList.add('on');document.getElementById('p-'+t.dataset.tab).classList.add('on');
}});
</script>
</body>
</html>
"#
        )
    }
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

impl Route {
    /// How specific the match is, plus the winning pattern/port label for diagnostics.
    fn matched_detail(&self, host: &str, port: u16) -> Option<((usize, bool), String)> {
        if self.hosts.is_empty() && self.ports.is_empty() {
            return None;
        }
        if !self.ports.is_empty() && !self.ports.contains(&port) {
            return None;
        }
        if self.hosts.is_empty() {
            return Some(((0, true), format!(":{port}")));
        }
        let (len, pattern) = self
            .hosts
            .iter()
            .filter_map(|pattern| Some((matched(pattern, host)?, pattern.as_str())))
            .max_by_key(|(len, _)| *len)?;
        let label =
            if self.ports.is_empty() { pattern.to_owned() } else { format!("{pattern} :{port}") };
        Some(((1 + len, !self.ports.is_empty()), label))
    }
}
impl Config {
    /// The networks this connection may use, best first. Empty means Windows chooses.
    ///
    /// `app` is only known for programs on this PC, where the normal app and
    /// website rules apply too.
    pub fn proxy_networks(&self, host: &str, port: u16, app: Option<&str>) -> Vec<String> {
        if let Some(network) = self.proxy.network_for(host, port) {
            return vec![network.to_owned()];
        }
        app.and_then(|app| self.networks_for(app, Some(host)))
            .unwrap_or_else(|| self.proxy.default_network.iter().cloned().collect())
    }

    /// Every network the proxy needs, so it does not take one down to bring up another.
    pub fn proxy_needs(&self) -> Vec<String> {
        let routes = self.proxy.routes.iter().map(|r| r.network.clone());
        let ports = self.proxy.ports.iter().map(|p| p.network.clone());
        let forwards = self.proxy.forwards.iter().filter_map(|f| f.network.clone());
        let rules = self.rules.iter().map(|r| r.network.clone());
        let mut all: Vec<String> = routes
            .chain(ports)
            .chain(forwards)
            .chain(self.proxy.default_network.clone())
            .chain(rules)
            .collect();
        all.sort();
        all.dedup();
        all
    }
}

/// The domains that a lowercase pattern stands for.
fn domains(pattern: &str) -> Vec<&str> {
    match SERVICES.iter().find(|(name, _)| *name == pattern) {
        Some((_, domains)) => domains.to_vec(),
        None => vec![pattern.strip_prefix("*.").unwrap_or(pattern)],
    }
}

/// Length of the domain or range in `pattern` that covers `host`. `host` must be lowercase.
fn matched(pattern: &str, host: &str) -> Option<usize> {
    let pattern = pattern.trim().trim_end_matches('.').to_ascii_lowercase();
    if let Ok(range) = pattern.parse::<Cidr>() {
        let address = host.parse().ok()?;
        return range.contains(address).then_some(range.prefix.into());
    }
    let covers = |domain: &str| {
        host.strip_suffix(domain).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
    };
    domains(&pattern).into_iter().filter(|d| !d.is_empty() && covers(d)).map(str::len).max()
}

/// Picks the adapter to move to a network that is not connected anywhere yet.
///
/// Each item is what that adapter is connected to. Adapters carrying a needed
/// network are left alone, unless another adapter carries the same one.
pub fn free_adapter(adapters: &[Option<String>], needed: &[String]) -> Option<usize> {
    let is_free = |(i, current): (usize, &Option<String>)| match current {
        None => true,
        Some(name) => {
            !needed.contains(name) || adapters[..i].iter().flatten().any(|earlier| earlier == name)
        }
    };
    adapters
        .iter()
        .position(Option::is_none)
        .or_else(|| (0..adapters.len()).find(|&i| is_free((i, &adapters[i]))))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    /// A tunnel, used for HTTPS.
    Connect { host: String, port: u16 },
    /// A plain HTTP request, with the head rewritten for the destination.
    Forward { host: String, port: u16, head: Vec<u8> },
    /// A device asks for its automatic proxy settings.
    Pac,
    /// A device opens the proxy address in a browser for quick setup instructions.
    SetupPage,
}

/// Splits a SOCKS5 UDP packet into its destination and contents.
pub fn parse_udp(packet: &[u8]) -> Option<(String, u16, &[u8])> {
    // Two unused bytes, then the fragment number. Fragments are not supported.
    let (&[_, _, 0, kind], rest) = packet.split_first_chunk::<4>()? else { return None };
    let (host, rest) = match kind {
        1 => {
            let (address, rest) = rest.split_first_chunk::<4>()?;
            (Ipv4Addr::from(*address).to_string(), rest)
        }
        3 => {
            let (&length, rest) = rest.split_first()?;
            let (name, rest) = rest.split_at_checked(length.into())?;
            (std::str::from_utf8(name).ok()?.to_owned(), rest)
        }
        _ => return None,
    };
    let (port, data) = rest.split_first_chunk::<2>()?;
    Some((host, u16::from_be_bytes(*port), data))
}

/// What goes before the contents of a SOCKS5 UDP packet that came from `source`.
pub fn udp_header(source: SocketAddrV4) -> [u8; 10] {
    let ([a, b, c, d], [high, low]) = (source.ip().octets(), source.port().to_be_bytes());
    [0, 0, 0, 1, a, b, c, d, high, low]
}

/// Extracts the `User-Agent` header value from an HTTP or CONNECT request head, if present.
pub fn parse_user_agent(head: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(head).ok()?;
    for line in text.split("\r\n").skip(1).take_while(|line| !line.is_empty()) {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("user-agent")
        {
            return crate::audit::sanitize_user_agent(value);
        }
    }
    None
}

/// Reads the head of a proxy request, up to and including the empty line.
pub fn parse_http(head: &[u8]) -> Option<Request> {
    let text = std::str::from_utf8(head).ok()?;
    let mut lines = text.split("\r\n");
    let mut words = lines.next()?.split(' ');
    let (method, target, version) = (words.next()?, words.next()?, words.next()?);
    if words.next().is_some() || !version.starts_with("HTTP/1.") {
        return None;
    }
    if method == "CONNECT" {
        let (host, port) = split_host(target, None)?;
        return Some(Request::Connect { host, port });
    }
    if method == "GET" {
        match target.split('?').next() {
            Some("/proxy.pac" | "/wpad.dat") => return Some(Request::Pac),
            Some("/" | "/setup") => return Some(Request::SetupPage),
            _ => {}
        }
    }
    let (scheme, rest) = target.split_at_checked(7)?;
    if !scheme.eq_ignore_ascii_case("http://") {
        return None;
    }
    let split = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(split);
    let (host, port) = split_host(authority, Some(80))?;
    let slash = if path.starts_with('/') { "" } else { "/" };
    let mut out = format!("{method} {slash}{path} {version}\r\n");
    for line in lines.take_while(|line| !line.is_empty()) {
        let name = line.split(':').next().unwrap_or("").trim();
        let for_proxy = ["connection", "proxy-connection", "proxy-authorization", "keep-alive"];
        if !for_proxy.iter().any(|h| name.eq_ignore_ascii_case(h)) {
            out.push_str(line);
            out.push_str("\r\n");
        }
    }
    // One request per connection: the next one may belong on another network.
    out.push_str("Connection: close\r\n\r\n");
    Some(Request::Forward { host, port, head: out.into_bytes() })
}

fn split_host(authority: &str, default_port: Option<u16>) -> Option<(String, u16)> {
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (host, rest) = rest.split_once(']')?;
        (host, rest.strip_prefix(':'))
    } else {
        match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    let port = match port {
        Some(port) => port.parse().ok()?,
        None => default_port?,
    };
    let valid = !host.is_empty() && !host.contains(|c: char| c.is_whitespace() || c == '@');
    valid.then(|| (host.to_owned(), port))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rule;

    fn config() -> Config {
        let route = |hosts: &[&str], network: &str| Route {
            hosts: hosts.iter().map(|h| (*h).to_owned()).collect(),
            ports: Vec::new(),
            network: network.into(),
        };
        Config {
            rules: vec![Rule {
                app: r"C:\Bruno\Bruno.exe".into(),
                network: "Dev".into(),
                fallbacks: Vec::new(),
                url: None,
            }],
            proxy: ProxyConfig {
                routes: vec![
                    route(&["whatsapp"], "Office"),
                    route(&["corp.example"], "Office"),
                    route(&["*.dev.corp.example"], "Dev"),
                ],
                ..ProxyConfig::default()
            },
            ..Config::default()
        }
    }

    #[test]
    fn routes_by_domain_and_most_specific_wins() {
        let config = config();
        let network = |host| config.proxy_networks(host, 443, None);
        assert_eq!(network("web.whatsapp.com"), ["Office"]);
        assert_eq!(network("MMG.WhatsApp.net."), ["Office"]);
        assert_eq!(network("portal.dev.corp.example"), ["Dev"]);
        assert_eq!(network("www.corp.example"), ["Office"]);
        // Only whole labels count, so look-alike domains do not match.
        assert!(network("notwhatsapp.com").is_empty());
        assert!(network("whatsapp.com.evil.example").is_empty());
        assert!(network("whatsapp").is_empty());
    }

    #[test]
    fn local_apps_use_their_own_rule_then_the_default() {
        let mut config = config();
        let bruno = Some(r"C:\Bruno\Bruno.exe");
        assert_eq!(config.proxy_networks("example.com", 443, bruno), ["Dev"]);
        assert_eq!(config.proxy_networks("web.whatsapp.com", 443, bruno), ["Office"]);
        config.proxy.default_network = Some("Office".into());
        assert_eq!(config.proxy_networks("example.com", 443, None), ["Office"]);
        assert_eq!(config.proxy_networks("example.com", 443, bruno), ["Dev"]);
    }

    #[test]
    fn routes_by_range_and_port() {
        let mut config = config();
        let route = |hosts: &[&str], ports: &[u16], network: &str| Route {
            hosts: hosts.iter().map(|h| (*h).to_owned()).collect(),
            ports: ports.to_vec(),
            network: network.into(),
        };
        config.proxy.routes.extend([
            route(&[], &[5432, 3306], "Dev"),
            route(&["10.20.0.0/16"], &[], "Dev"),
            route(&["10.20.9.9"], &[], "Office"),
            route(&["corp.example"], &[1521], "Dev"),
            route(&[], &[], "Never"),
        ]);
        let network = |host, port| config.proxy_networks(host, port, None);
        assert_eq!(network("db.example", 5432), ["Dev"]);
        assert!(network("db.example", 443).is_empty());
        assert_eq!(network("10.20.1.7", 443), ["Dev"]);
        assert_eq!(network("10.20.9.9", 443), ["Office"]);
        assert!(network("10.21.0.1", 443).is_empty());
        // A named port decides between equal hosts, but a host beats only a port.
        assert_eq!(network("www.corp.example", 1521), ["Dev"]);
        assert_eq!(network("www.corp.example", 443), ["Office"]);
        assert_eq!(network("web.whatsapp.com", 5432), ["Office"]);
    }

    #[test]
    fn reads_what_people_type() {
        let read = |text: &str| Route::new(text, "Dev".into()).map(|route| route.targets());
        let good = |text: &str, expected: &str| assert_eq!(read(text), Ok(expected.into()));
        good("whatsapp", "whatsapp");
        good("App.example.com,*.dev.example", "app.example.com, *.dev.example");
        good(" https://app.example.com/login?x=1 ", "app.example.com");
        good("https://app.example.com:8443/x", "app.example.com, :8443");
        good("app.example.com/login", "app.example.com");
        good("10.20.0.0/16 10.0.0.7;10.0.0.7", "10.20.0.0/16, 10.0.0.7");
        good(":5432, 3306, 5432", ":3306, :5432");
        good("db.example, :5432", "db.example, :5432");
        good("10.0.0.7:5432", "10.0.0.7, :5432");
        for bad in [
            "",
            " , ",
            ":0",
            ":70000",
            "10.0.0/8",
            "10.0.0.0/40",
            "10.0.0",
            "a..b",
            "a b:1",
            "x\"y",
            "*",
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
        // What is shown can always be read again.
        let shown = read("whatsapp, 10.20.0.0/16, :5432").unwrap();
        good(&shown, &shown);
        // A mistake leaves the route as it was.
        let mut route = Route::new("a.example", "Dev".into()).unwrap();
        assert!(route.set_targets("b.example, :0").is_err());
        assert_eq!(route.targets(), "a.example");

        let mut route = Route::new("a.example, b.example, :1, :2", "Dev".into()).unwrap();
        route.remove_target(2);
        route.remove_target(0);
        assert_eq!(route.targets(), "b.example, :2");
        route.remove_target(9);
        route.remove_target(1);
        route.remove_target(0); // a route without targets would match nothing
        assert_eq!(route.targets(), "b.example");
    }

    #[test]
    fn edits_forwards_and_clients() {
        let mut proxy = ProxyConfig::default();
        proxy.add_forward("db.example:5432", "Dev".into()).unwrap();
        proxy.add_forward("other.example:5432", "Dev".into()).unwrap();
        let ports = |proxy: &ProxyConfig| -> Vec<u16> {
            proxy.forwards.iter().map(|f| f.listen.port()).collect()
        };
        assert_eq!(ports(&proxy), [15433, 15432]);
        assert!(proxy.forwards[0].listen.ip().is_loopback());
        assert!(proxy.set_forward_port(0, "15432").is_err());
        assert!(proxy.set_forward_port(0, "8899").is_err());
        proxy.set_forward_port(0, "2000").unwrap();
        assert_eq!(ports(&proxy), [2000, 15432]);
        for bad in ["db.example", "db.example:0", ":5432", "a b:1", ""] {
            assert!(proxy.add_forward(bad, "Dev".into()).is_err(), "{bad}");
        }

        proxy.add_pinned_port("Dev".into()).unwrap();
        proxy.add_pinned_port("Office".into()).unwrap();
        assert_eq!(proxy.ports.iter().map(|p| p.listen.port()).collect::<Vec<_>>(), [8901, 8900]);
        assert!(proxy.set_pinned_port(0, "8899").is_err());
        assert!(proxy.set_pinned_port(0, "8900").is_err());
        proxy.set_pinned_port(0, "8910").unwrap();
        assert_eq!(proxy.ports[0].listen.port(), 8910);

        proxy.set_shared(true);
        assert_eq!(proxy.clients_text(), "192.168.137.0/24");
        assert!(proxy.listen.ip().is_unspecified() && proxy.listen.port() == 8899);
        assert!(proxy.forwards.iter().all(|f| f.listen.ip().is_unspecified()));
        assert!(proxy.ports.iter().all(|p| p.listen.ip().is_unspecified()));
        assert!(proxy.set_clients("10.0.0.7, nope").is_err());
        proxy.set_clients("10.0.0.7 10.0.0.7").unwrap();
        proxy.set_shared(false);
        assert!(proxy.listen.ip().is_loopback());
        assert!(proxy.forwards.iter().all(|f| f.listen.ip().is_loopback()));
        assert!(proxy.ports.iter().all(|p| p.listen.ip().is_loopback()));
        assert_eq!(proxy.clients_text(), "10.0.0.7");
    }

    #[test]
    fn renders_setup_page_and_masks_pac_ranges() {
        let mut config = config();
        config.proxy.routes[0].hosts.push("10.20.1.99/24".into());
        config.proxy.add_pinned_port("Office <Dev>".into()).unwrap();
        config.proxy.add_forward("db.example:5432", "Dev".into()).unwrap();
        let pac = config.proxy.pac("192.168.137.1:8899".parse().unwrap(), false);
        assert!(pac.contains("isInNet(host, \"10.20.1.0\", \"255.255.255.0\")"));
        let page = config.proxy.setup_page("192.168.137.1:8899".parse().unwrap());
        assert!(page.contains("http://192.168.137.1:8899/proxy.pac"));
        assert!(page.contains("192.168.137.1:8900"));
        assert!(page.contains("Office &lt;Dev&gt;"));
        assert!(page.contains("192.168.137.1:15432"));
        assert_eq!(parse_http(b"GET / HTTP/1.1\r\n\r\n"), Some(Request::SetupPage));
        assert_eq!(parse_http(b"GET /setup?x=1 HTTP/1.1\r\n\r\n"), Some(Request::SetupPage));
    }

    #[test]
    fn explains_destination_matches() {
        let mut config = config();
        config.proxy.default_network = Some("Office".into());
        config.proxy.routes.push(Route::new(":5432, :3306", "Dev".into()).unwrap());

        let m = config.proxy.explain("https://api.dev.corp.example/v1/users").unwrap();
        assert_eq!(m.network.as_deref(), Some("Dev"));
        assert_eq!(m.reason, "matched *.dev.corp.example");

        let m = config.proxy.explain("web.whatsapp.com").unwrap();
        assert_eq!(m.network.as_deref(), Some("Office"));
        assert_eq!(m.reason, "matched whatsapp");

        let m = config.proxy.explain("10.20.1.7:5432").unwrap();
        assert_eq!(m.network.as_deref(), Some("Dev"));
        assert_eq!(m.reason, "matched :5432");

        let m = config.proxy.explain("https://example.org").unwrap();
        assert_eq!(m.network.as_deref(), Some("Office"));
        assert_eq!(m.reason, "default network");

        config.proxy.default_network = None;
        let m = config.proxy.explain("example.org").unwrap();
        assert_eq!(m.network, None);
        assert_eq!(m.reason, "Windows decides");
        assert!(config.proxy.explain("   ").is_none());
    }

    #[test]
    fn imports_and_exports_toml_snippets() {
        let mut original = ProxyConfig {
            enabled: true,
            default_network: Some("Office".into()),
            ..ProxyConfig::default()
        };
        original.set_shared(true);
        original.routes.push(Route::new("whatsapp", "Office".into()).unwrap());
        original.add_pinned_port("Dev".into()).unwrap();
        original.add_forward("db.example.com:5432", "Dev".into()).unwrap();

        let snippet = original.to_toml_snippet().unwrap();
        assert!(snippet.contains("[proxy]"));
        assert_eq!(ProxyConfig::from_toml_snippet(&snippet).unwrap(), original);

        // Bare body without [proxy] header also works.
        let bare = "enabled = true\nlisten = \"0.0.0.0:8899\"\nclients = [\"192.168.137.0/24\"]\n";
        let parsed = ProxyConfig::from_toml_snippet(bare).unwrap();
        assert!(parsed.enabled && parsed.is_shared());

        assert!(ProxyConfig::from_toml_snippet("").is_err());
        assert!(ProxyConfig::from_toml_snippet("not = [valid").is_err());
        assert!(
            ProxyConfig::from_toml_snippet("[proxy]\nenabled = true\nclients = [\"0.0.0.0/0\"]\n")
                .is_err()
        );
        assert!(
            ProxyConfig::from_toml_snippet(
                "[proxy]\n[[proxy.forward]]\nlisten = \"127.0.0.1:15432\"\nto = \"bad-target\"\n"
            )
            .is_err()
        );
        let mut guarded = ProxyConfig::default();
        assert!(guarded.set_clients("0.0.0.0/0").is_err());
        assert!(guarded.set_clients("::/0").is_err());
    }

    #[test]
    fn remaps_networks_and_guards_remote_pac() {
        let mut proxy =
            ProxyConfig { default_network: Some("Office-A".into()), ..ProxyConfig::default() };
        proxy.routes.push(Route::new("whatsapp", "Office-A".into()).unwrap());
        proxy.routes.push(Route::new("*.dev.example.com", "Dev-A".into()).unwrap());
        proxy.add_pinned_port("Dev-A".into()).unwrap();
        proxy.add_forward("db.example.com:5432", "Dev-A".into()).unwrap();

        assert_eq!(proxy.remap_network("Dev-A", "Dev-B"), 3);
        assert_eq!(proxy.routes[1].network, "Dev-B");
        assert_eq!(proxy.ports[0].network, "Dev-B");
        assert_eq!(proxy.forwards[0].network.as_deref(), Some("Dev-B"));
        assert_eq!(proxy.default_network.as_deref(), Some("Office-A"));

        let remote_pac = proxy.pac("192.168.137.1:8899".parse().unwrap(), true);
        assert!(remote_pac.contains(
            "if (!isInNet(myIpAddress(), \"192.168.137.0\", \"255.255.255.0\")) return \"DIRECT\";"
        ));
        let local_pac = proxy.pac("127.0.0.1:8899".parse().unwrap(), true);
        assert!(!local_pac.contains("myIpAddress"));
    }

    #[test]
    fn matches_and_round_trips_hotspot_client_config() {
        let mut client = ClientConfig { enabled: true, cli_env: true, hotspots: Vec::new() };
        client.add_hotspot("Office-Hotspot".into(), "192.168.137.1:8899").unwrap();
        assert!(client.add_hotspot("office-hotspot".into(), "192.168.137.1:8899").is_err());
        assert!(client.add_hotspot("Other".into(), "bad").is_err());

        assert!(client.matching(&["Home-WiFi".into()]).is_none());
        let matched = client.matching(&["office-hotspot".into()]).unwrap();
        assert_eq!(matched.proxy, "192.168.137.1:8899");

        let snippet = client.to_toml_snippet().unwrap();
        assert_eq!(ClientConfig::from_toml_snippet(&snippet).unwrap(), client);

        client.enabled = false;
        assert!(client.matching(&["Office-Hotspot".into()]).is_none());
    }

    #[test]
    fn ranges_cover_the_right_addresses() {
        let covers = |range: &str, address: &str| {
            range.parse::<Cidr>().unwrap().contains(address.parse().unwrap())
        };
        assert!(covers("192.168.137.0/24", "192.168.137.254"));
        assert!(covers("192.168.137.0/24", "::ffff:192.168.137.5"));
        assert!(!covers("192.168.137.0/24", "192.168.138.1"));
        assert!(covers("0.0.0.0/0", "8.8.8.8") && !covers("0.0.0.0/0", "2001:db8::1"));
        assert!(covers("2001:db8::/32", "2001:db8:1::1"));
        for bad in ["192.168.137.0/33", "192.168.137/24", "a/8", "10.0.0.1/", ""] {
            assert!(bad.parse::<Cidr>().is_err(), "{bad}");
        }
        assert_eq!("10.0.0.7/32".parse::<Cidr>().unwrap().to_string(), "10.0.0.7");
        assert_eq!("10.0.0.0/8".parse::<Cidr>().unwrap().to_string(), "10.0.0.0/8");
    }

    #[test]
    fn writes_automatic_settings() {
        let mut config = config();
        config.proxy.routes[0].hosts.extend(["10.20.0.0/16".into(), "x\") evil(\"".into()]);
        let pac = config.proxy.pac("192.168.137.1:8899".parse().unwrap(), false);
        assert!(pac.contains("var proxy = \"PROXY 192.168.137.1:8899\";"));
        assert!(pac.contains("host == \"whatsapp.net\" || dnsDomainIs(host, \".whatsapp.net\")"));
        assert!(pac.contains("isInNet(host, \"10.20.0.0\", \"255.255.0.0\")"));
        assert!(pac.contains("dnsDomainIs(host, \".dev.corp.example\")"));
        assert!(!pac.contains("evil"));
        assert!(pac.ends_with("return \"DIRECT\";\n}\n"));
        let all = config.proxy.pac("192.168.137.1:8899".parse().unwrap(), true);
        assert!(all.ends_with("return proxy;\n}\n"));
        assert_eq!(parse_http(b"GET /proxy.pac HTTP/1.1\r\n\r\n"), Some(Request::Pac));
        assert_eq!(parse_http(b"GET /wpad.dat HTTP/1.1\r\n\r\n"), Some(Request::Pac));
    }

    #[test]
    fn reads_and_writes_udp_packets() {
        let mut packet = udp_header("1.2.3.4:3478".parse().unwrap()).to_vec();
        packet.extend(b"hi");
        assert_eq!(parse_udp(&packet), Some(("1.2.3.4".into(), 3478, &b"hi"[..])));
        assert_eq!(parse_udp(b"\0\0\0\x03\x01a\0\x35x"), Some(("a".into(), 53, &b"x"[..])));
        packet[2] = 1;
        assert_eq!(parse_udp(&packet), None);
        for length in 0..10 {
            assert_eq!(parse_udp(&[0, 0, 0, 1, 1, 2, 3, 4, 0, 53][..length]), None);
        }
    }

    #[test]
    fn other_devices_must_be_listed() {
        let mut proxy = ProxyConfig::default();
        let phone: IpAddr = "10.0.0.7".parse().unwrap();
        assert!(proxy.allows("127.0.0.1".parse().unwrap()));
        assert!(!proxy.allows(phone));
        proxy.clients.push("10.0.0.7".parse().unwrap());
        assert!(proxy.allows(phone));
        assert!(proxy.allows("::ffff:10.0.0.7".parse().unwrap()));
        assert!(!proxy.allows("10.0.0.8".parse().unwrap()));
    }

    #[test]
    fn only_moves_an_adapter_nobody_needs() {
        let on = |name: &str| Some(name.to_owned());
        let needed = ["Office".to_owned(), "Dev".to_owned()];
        assert_eq!(free_adapter(&[on("Office"), None], &needed), Some(1));
        assert_eq!(free_adapter(&[on("Guest"), on("Office")], &needed), Some(0));
        assert_eq!(free_adapter(&[on("Office"), on("Office")], &needed), Some(1));
        assert_eq!(free_adapter(&[on("Office"), on("Dev")], &needed), None);
        assert_eq!(free_adapter(&[], &needed), None);
    }

    #[test]
    fn reads_tunnel_requests() {
        let connect = |host: &str, port| Some(Request::Connect { host: host.into(), port });
        assert_eq!(
            parse_http(b"CONNECT a.example:443 HTTP/1.1\r\n\r\n"),
            connect("a.example", 443)
        );
        assert_eq!(parse_http(b"CONNECT [::1]:8443 HTTP/1.1\r\n\r\n"), connect("::1", 8443));
        for bad in
            ["CONNECT a.example HTTP/1.1", "CONNECT :443 HTTP/1.1", "GET /unknown HTTP/1.1", ""]
        {
            assert_eq!(parse_http(format!("{bad}\r\n\r\n").as_bytes()), None, "{bad}");
        }
    }

    #[test]
    fn rewrites_plain_requests() {
        let head = b"GET http://a.example:8080/x?y=1 HTTP/1.1\r\nHost: a.example:8080\r\n\
            Proxy-Connection: keep-alive\r\nAccept: */*\r\n\r\n";
        let Some(Request::Forward { host, port, head }) = parse_http(head) else { panic!() };
        assert_eq!((host.as_str(), port), ("a.example", 8080));
        assert_eq!(
            String::from_utf8(head).unwrap(),
            "GET /x?y=1 HTTP/1.1\r\nHost: a.example:8080\r\nAccept: */*\r\nConnection: close\r\n\r\n"
        );
        let Some(Request::Forward { head, port, .. }) =
            parse_http(b"GET http://a.example?q HTTP/1.1\r\n\r\n")
        else {
            panic!()
        };
        assert_eq!(port, 80);
        assert!(head.starts_with(b"GET /?q HTTP/1.1\r\n"));
    }

    #[test]
    fn settings_round_trip() {
        let mut saved = config();
        saved.proxy.clients.push("192.168.137.0/24".parse().unwrap());
        saved.proxy.routes[0].ports = vec![443, 5222];
        saved.proxy.forwards.push(Forward {
            listen: "127.0.0.1:15432".parse().unwrap(),
            to: "db.example:5432".into(),
            network: Some("Dev".into()),
        });
        assert_eq!(saved.proxy.forwards[0].target(), Some(("db.example".into(), 5432)));
        let text = toml::to_string_pretty(&saved).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), saved);
        // Settings files from before the proxy existed keep it off.
        assert!(!toml::from_str::<Config>("periodic_check = true").unwrap().proxy.enabled);
    }

    #[test]
    fn blocks_restricted_hosts_and_extracts_user_agent() {
        let mut proxy = ProxyConfig::default();
        proxy.set_blocked("*.restricted.example, 203.0.113.0/24, blocked.test").unwrap();
        assert_eq!(proxy.blocked_match("sub.restricted.example"), Some("*.restricted.example"));
        assert_eq!(proxy.blocked_match("203.0.113.42"), Some("203.0.113.0/24"));
        assert_eq!(proxy.blocked_match("allowed.example"), None);

        let explained = proxy.explain("https://sub.restricted.example/login").unwrap();
        assert_eq!(explained.network, None);
        assert_eq!(explained.reason, "blocked by *.restricted.example");

        let head = b"CONNECT api.example:443 HTTP/1.1\r\nHost: api.example:443\r\n\
            User-Agent: TestClient/1.2\r\n\r\n";
        assert_eq!(parse_user_agent(head).as_deref(), Some("TestClient/1.2"));
    }

    #[test]
    fn builds_generic_transparent_plan_excluding_default_network() {
        let mut proxy = ProxyConfig {
            default_network: Some("Main-WiFi".into()),
            ..ProxyConfig::default()
        };
        proxy.routes = vec![
            Route { hosts: vec!["whatsapp".into()], ports: vec![], network: "Main-WiFi".into() },
            Route {
                hosts: vec![
                    "*.dev.example.com".into(),
                    "api.internal.example".into(),
                    "10.20.30.5/24".into(),
                    "198.51.100.7".into(),
                ],
                ports: vec![],
                network: "Dev-WiFi".into(),
            },
        ];
        let plan = proxy.transparent_plan();
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].network, "Dev-WiFi");
        assert_eq!(plan[0].prefixes, vec!["10.20.30.0/24", "198.51.100.7/32"]);
        assert_eq!(plan[0].nrpt_namespaces, vec![".dev.example.com", "api.internal.example"]);
        assert_eq!(plan[0].exact_hosts, vec!["api.internal.example"]);
    }
}
