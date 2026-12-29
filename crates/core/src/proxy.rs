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

/// Names that stand for all domains of a service.
const SERVICES: &[(&str, &[&str])] = &[("whatsapp", &["whatsapp.com", "whatsapp.net", "wa.me"])];

/// PostgreSQL, MySQL, SQL Server, Oracle, Redis and MongoDB.
pub const DATABASE_PORTS: [u16; 6] = [5432, 3306, 1433, 1521, 6379, 27017];

/// The address of this PC on its own mobile hotspot, and the range of the devices on it.
/// Windows uses the same ones everywhere.
pub const HOTSPOT_ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 168, 137, 1);
const HOTSPOT_DEVICES: Cidr =
    Cidr { address: IpAddr::V4(Ipv4Addr::new(192, 168, 137, 0)), prefix: 24 };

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
    #[serde(rename = "forward", skip_serializing_if = "Vec::is_empty")]
    pub forwards: Vec<Forward>,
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
            forwards: Vec::new(),
        }
    }
}

impl ProxyConfig {
    pub fn clients_text(&self) -> String {
        self.clients.iter().map(Cidr::to_string).collect::<Vec<_>>().join(", ")
    }

    pub fn set_clients(&mut self, text: &str) -> Result<(), String> {
        let mut clients = Vec::new();
        for item in split_list(text) {
            let range = item.parse::<Cidr>()?;
            if !clients.contains(&range) {
                clients.push(range);
            }
        }
        self.clients = clients;
        Ok(())
    }

    /// Opens the proxy to other devices, or closes it. Keeps the list for next time.
    pub fn set_shared(&mut self, shared: bool) {
        let address = if shared { Ipv4Addr::UNSPECIFIED } else { Ipv4Addr::LOCALHOST };
        self.listen.set_ip(address.into());
        if shared && self.clients.is_empty() {
            self.clients.push(HOTSPOT_DEVICES);
        }
    }

    /// Adds a forward on a port of this PC that resembles the original one.
    pub fn add_forward(&mut self, to: &str, network: String) -> Result<(), String> {
        let listen = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0);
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
        self.listen.port() == port || self.forwards.iter().any(|f| f.listen.port() == port)
    }

    pub fn allows(&self, client: IpAddr) -> bool {
        let client = client.to_canonical();
        client.is_loopback() || self.clients.iter().any(|range| range.contains(client))
    }

    /// The network of the most specific route for this destination.
    fn network_for(&self, host: &str, port: u16) -> Option<&str> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.routes
            .iter()
            // `max_by_key` returns the last of equals; the first rule should win.
            .rev()
            .filter_map(|route| Some((route.matched(&host, port)?, &*route.network)))
            .max_by_key(|(score, _)| *score)
            .map(|(_, network)| network)
    }

    /// A script that tells other devices which destinations go to the proxy at `address`.
    ///
    /// Without `everything`, destinations without a route stay outside the proxy.
    /// Routes with only ports are left out: browsers do not connect to databases.
    pub fn pac(&self, address: SocketAddr, everything: bool) -> String {
        let mut script = format!(
            "function FindProxyForURL(url, host) {{\n  \
             var proxy = \"PROXY {address}\";\n  \
             host = host.toLowerCase();\n  \
             if (isPlainHostName(host) || host == \"127.0.0.1\" || host == \"{}\") return \"DIRECT\";\n",
            address.ip()
        );
        for pattern in self.routes.iter().flat_map(|route| &route.hosts) {
            let pattern = pattern.trim().trim_end_matches('.').to_ascii_lowercase();
            if let Ok(range) = pattern.parse::<Cidr>() {
                if let IpAddr::V4(start) = range.address {
                    let mask = u32::MAX.checked_shl(32 - u32::from(range.prefix)).unwrap_or(0);
                    let _ = writeln!(
                        script,
                        "  if (/^[0-9.]+$/.test(host) && isInNet(host, \"{start}\", \"{}\")) return proxy;",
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
}

impl Route {
    /// How specific the match is. The host counts first, then whether the port is named.
    fn matched(&self, host: &str, port: u16) -> Option<(usize, bool)> {
        if self.hosts.is_empty() && self.ports.is_empty() {
            return None;
        }
        if !self.ports.is_empty() && !self.ports.contains(&port) {
            return None;
        }
        let host = if self.hosts.is_empty() {
            0
        } else {
            1 + self.hosts.iter().filter_map(|pattern| matched(pattern, host)).max()?
        };
        Some((host, !self.ports.is_empty()))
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
        let forwards = self.proxy.forwards.iter().filter_map(|f| f.network.clone());
        let rules = self.rules.iter().map(|r| r.network.clone());
        let mut all: Vec<String> =
            routes.chain(forwards).chain(self.proxy.default_network.clone()).chain(rules).collect();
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
    if method == "GET" && target.split('?').next() == Some("/proxy.pac") {
        return Some(Request::Pac);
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

        proxy.set_shared(true);
        assert_eq!(proxy.clients_text(), "192.168.137.0/24");
        assert!(proxy.listen.ip().is_unspecified() && proxy.listen.port() == 8899);
        assert!(proxy.set_clients("10.0.0.7, nope").is_err());
        proxy.set_clients("10.0.0.7 10.0.0.7").unwrap();
        proxy.set_shared(false);
        assert!(proxy.listen.ip().is_loopback());
        assert_eq!(proxy.clients_text(), "10.0.0.7");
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
        for bad in ["CONNECT a.example HTTP/1.1", "CONNECT :443 HTTP/1.1", "GET / HTTP/1.1", ""] {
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
}
