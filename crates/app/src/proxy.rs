//! The routing proxy: sends each connection through the Wi-Fi adapter its rule asks for.
//!
//! Speaks HTTP and SOCKS5 (TCP and UDP) on one port. When the network a rule asks for
//! is not available the connection fails, rather than going out through another one.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{
    IpAddr, Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock};
use std::thread::{self, JoinHandle, Scope};
use std::time::{Duration, Instant};

use switcheroo_core::proxy::{
    Request, free_adapter, parse_http, parse_udp, parse_user_agent, udp_header,
};
use switcheroo_core::{
    AuditEntry, AuditWriter, Config, DeviceFingerprint, Forward, PinnedPort, ProxyConfig,
};
use switcheroo_platform::net::{self, Adapter};
use switcheroo_platform::system;
use switcheroo_platform::wifi::Wifi;
const MAX_CONNECTIONS: usize = 512;
const MAX_HEAD: usize = 32 * 1024;
/// How long a client may take to say what it wants.
const HANDSHAKE: Duration = Duration::from_secs(15);
const CONNECT: Duration = Duration::from_secs(10);
/// How long to wait for a Wi-Fi network to come up, and when to try again after that.
const JOIN: Duration = Duration::from_secs(15);
const JOIN_AGAIN: Duration = Duration::from_secs(45);
const SCAN_AGAIN: Duration = Duration::from_secs(5);
/// How long the list of connected adapters is reused.
const FRESH: Duration = Duration::from_secs(2);

/// How often a UDP relay checks whether it should stop.
const UDP_CHECK: Duration = Duration::from_secs(1);
/// How long a UDP destination that could not be reached is ignored.
const UDP_AGAIN: Duration = Duration::from_secs(10);
const MAX_UDP_TARGETS: usize = 1024;
const DEVICE_CACHE_TTL: Duration = Duration::from_secs(300);
const MAX_CACHED_DEVICES: usize = 256;

/// A running proxy. Stops accepting connections when dropped.
pub struct Proxy {
    shared: Arc<Shared>,
    /// The main proxy comes first, then any pinned ports and forwards.
    listeners: Vec<(SocketAddr, JoinHandle<()>)>,
    ports: Vec<PinnedPort>,
    forwards: Vec<Forward>,
}

#[derive(Clone)]
enum ListenerKind {
    Main,
    Pinned(String),
    Forward(Forward),
}

struct Shared {
    config: RwLock<Config>,
    links: Links,
    devices: Arc<DeviceRegistry>,
    audit: AuditWriter,
    stopping: AtomicBool,
    active: AtomicUsize,
    /// Prints every connection. Off in the tray, so visited sites are not recorded.
    verbose: bool,
}

struct AuditEvent<'a> {
    action: &'static str,
    proto: &'static str,
    host: &'a str,
    port: u16,
    network: Option<String>,
    reason: Option<String>,
    user_agent: Option<String>,
}

struct CachedDevice {
    mac: Option<String>,
    hostname: Option<String>,
    checked: Instant,
    resolving_host: bool,
}

#[derive(Default)]
struct DeviceRegistry {
    entries: Mutex<HashMap<IpAddr, CachedDevice>>,
}

impl DeviceRegistry {
    fn fingerprint(self: &Arc<Self>, ip: IpAddr, user_agent: Option<String>) -> DeviceFingerprint {
        let ip = ip.to_canonical();
        let (mac, hostname) = match ip {
            IpAddr::V4(v4) if !v4.is_loopback() => self.lookup_v4(v4),
            _ => (None, None),
        };
        DeviceFingerprint::new(ip.to_string(), mac, hostname, user_agent)
    }

    fn lookup_v4(self: &Arc<Self>, ip: Ipv4Addr) -> (Option<String>, Option<String>) {
        let key = IpAddr::V4(ip);
        let now = Instant::now();
        let (need_mac, need_host, existing) = {
            let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            match entries.get(&key) {
                Some(entry) if now.duration_since(entry.checked) < DEVICE_CACHE_TTL => {
                    (false, false, Some((entry.mac.clone(), entry.hostname.clone())))
                }
                Some(entry) => (
                    true,
                    !entry.resolving_host,
                    Some((entry.mac.clone(), entry.hostname.clone())),
                ),
                None => (true, true, None),
            }
        };
        if !need_mac {
            return existing.unwrap_or((None, None));
        }
        // SendARP checks the local kernel ARP cache first (~0.1 ms for connected LAN peers).
        let mac = net::mac_of(ip).or_else(|| existing.as_ref().and_then(|(m, _)| m.clone()));
        let hostname = existing.and_then(|(_, h)| h);
        {
            let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            if entries.len() >= MAX_CACHED_DEVICES && !entries.contains_key(&key) {
                entries.clear();
            }
            let entry = entries.entry(key).or_insert(CachedDevice {
                mac: None,
                hostname: None,
                checked: now,
                resolving_host: false,
            });
            entry.mac = mac.clone();
            entry.checked = now;
            if need_host {
                entry.resolving_host = true;
            }
        }
        if need_host {
            let registry = Arc::clone(self);
            let _ = thread::Builder::new().name("device-name".into()).spawn(move || {
                let resolved = net::hostname_of(ip);
                let mut entries = registry.entries.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(entry) = entries.get_mut(&key) {
                    if resolved.is_some() {
                        entry.hostname = resolved;
                    }
                    entry.resolving_host = false;
                }
            });
        }
        (mac, hostname)
    }
}

impl Proxy {
    pub fn start(config: Config, verbose: bool) -> io::Result<Self> {
        let listen = |address: SocketAddr| {
            TcpListener::bind(address)
                .map_err(|e| io::Error::new(e.kind(), format!("cannot listen on {address}: {e}")))
        };
        let pinned_ports = config.proxy.ports.clone();
        let forwards = config.proxy.forwards.clone();
        // Everything has to work before the first connection is accepted.
        let mut listeners = vec![(listen(config.proxy.listen)?, ListenerKind::Main)];
        for pinned in &pinned_ports {
            listeners.push((listen(pinned.listen)?, ListenerKind::Pinned(pinned.network.clone())));
        }
        for forward in &forwards {
            if forward.target().is_none() {
                return Err(io::Error::other(format!("`{}` is not host:port", forward.to)));
            }
            listeners.push((listen(forward.listen)?, ListenerKind::Forward(forward.clone())));
        }
        let audit_max = config.proxy.audit_max_bytes();
        let shared = Arc::new(Shared {
            config: RwLock::new(config),
            links: Links::default(),
            devices: Arc::new(DeviceRegistry::default()),
            audit: AuditWriter::new(system::audit_log_file(), audit_max),
            stopping: AtomicBool::new(false),
            active: AtomicUsize::new(0),
            verbose,
        });
        let mut proxy = Self { shared, listeners: Vec::new(), ports: pinned_ports, forwards };
        for (listener, kind) in listeners {
            let address = listener.local_addr()?;
            let shared = proxy.shared.clone();
            let thread = thread::Builder::new()
                .name("proxy".into())
                .spawn(move || accept_all(&listener, &kind, &shared))?;
            proxy.listeners.push((address, thread));
        }
        Ok(proxy)
    }

    pub fn address(&self) -> SocketAddr {
        self.listeners[0].0
    }

    pub fn pinned_count(&self) -> usize {
        self.ports.len()
    }

    /// True if `set_config` is enough for these settings, without a restart.
    pub fn listens_for(&self, config: &ProxyConfig) -> bool {
        config.enabled
            && config.listen == self.address()
            && config.ports == self.ports
            && config.forwards == self.forwards
    }

    /// Applies new rules to new connections, without closing the open ones.
    pub fn set_config(&self, config: Config) {
        self.shared.audit.set_max_total_bytes(config.proxy.audit_max_bytes());
        *self.shared.config.write().unwrap_or_else(PoisonError::into_inner) = config;
    }

    /// Blocks for as long as the proxy runs.
    pub fn wait(mut self) {
        for (_, thread) in self.listeners.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        for (mut address, thread) in self.listeners.drain(..) {
            // Wakes the thread up from `accept`.
            if address.ip().is_unspecified() {
                address.set_ip(Ipv4Addr::LOCALHOST.into());
            }
            if TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_ok() {
                let _ = thread.join();
            }
        }
    }
}

fn accept_all(listener: &TcpListener, kind: &ListenerKind, shared: &Arc<Shared>) {
    loop {
        let accepted = listener.accept();
        if shared.stopping.load(Ordering::SeqCst) {
            return;
        }
        let Ok((client, from)) = accepted else {
            thread::sleep(Duration::from_millis(100));
            continue;
        };
        if !shared.config().proxy.allows(from.ip()) {
            shared.log(format_args!("refused {}: not in `clients`", from.ip()));
            let caller = Caller { address: from.ip().to_canonical(), is_local: false, app: None };
            shared.audit(
                &caller,
                AuditEvent {
                    action: "refuse",
                    proto: "TCP",
                    host: "-",
                    port: listener.local_addr().map(|a| a.port()).unwrap_or(0),
                    network: None,
                    reason: Some("not in allowed clients".into()),
                    user_agent: None,
                },
            );
            continue;
        }
        if shared.active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            shared.active.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let guard = Active(shared.clone());
        let kind = kind.clone();
        let _ = thread::Builder::new().spawn(move || {
            let caller = Caller::of(&client, from);
            let _ = match kind {
                ListenerKind::Main => serve(client, &caller, None, &guard.0),
                ListenerKind::Pinned(network) => serve(client, &caller, Some(&network), &guard.0),
                ListenerKind::Forward(forward) => {
                    serve_forward(client, &caller, &forward, &guard.0)
                }
            };
        });
    }
}
/// Counts a connection for as long as it is open.
struct Active(Arc<Shared>);

impl Drop for Active {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Shared {
    fn config(&self) -> Config {
        self.config.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn log(&self, text: std::fmt::Arguments) {
        if self.verbose {
            // Not `println!`, which panics when the output was closed.
            let _ = writeln!(io::stdout(), "{text}");
        }
    }

    fn audit(&self, caller: &Caller, event: AuditEvent<'_>) {
        if !self.config().proxy.audit_log {
            return;
        }
        let device = self.devices.fingerprint(caller.address, event.user_agent);
        let app = caller
            .app
            .as_deref()
            .map(|path| path.rsplit(['\\', '/']).next().unwrap_or(path).to_owned());
        let entry = AuditEntry::now(event.action, event.proto, event.host, event.port, device)
            .with_network(event.network)
            .with_reason(event.reason)
            .with_app(app);
        self.audit.record(&entry);
    }
}

/// Who opened a connection to the proxy.
struct Caller {
    address: IpAddr,
    is_local: bool,
    /// The program, if it runs on this PC.
    app: Option<String>,
}

impl Caller {
    fn of(client: &TcpStream, from: SocketAddr) -> Self {
        let address = from.ip().to_canonical();
        let is_local = address.is_loopback();
        let app = match (from, client.local_addr()) {
            (SocketAddr::V4(from), Ok(SocketAddr::V4(to))) if is_local => net::program_of(from, to),
            _ => None,
        };
        Self { address, is_local, app: app.map(|path| path.to_string_lossy().into_owned()) }
    }
}

/// How to answer the client, which depends on the protocol it speaks.
enum Reply {
    Tunnel,
    Forward(Vec<u8>),
    Socks,
}

fn serve(
    mut client: TcpStream,
    caller: &Caller,
    pinned: Option<&str>,
    shared: &Shared,
) -> io::Result<()> {
    client.set_read_timeout(Some(HANDSHAKE))?;
    client.set_write_timeout(Some(HANDSHAKE))?;
    let _ = client.set_nodelay(true);
    let mut first = [0];
    if client.peek(&mut first)? == 0 {
        return Ok(());
    }
    // Bytes after the request that already belong to the destination.
    let mut early = Vec::new();
    let mut user_agent = None;
    let (host, port, reply) = if first[0] == 5 {
        match read_socks(&mut client)? {
            Socks::Connect(host, port) => (host, port, Reply::Socks),
            Socks::Udp => return serve_udp(client, caller, pinned, shared),
        }
    } else {
        let mut head = Vec::new();
        let end = read_head(&mut client, &mut head)?;
        early = head.split_off(end);
        user_agent = parse_user_agent(&head);
        match parse_http(&head) {
            Some(Request::Connect { host, port }) => (host, port, Reply::Tunnel),
            Some(Request::Forward { host, port, head }) => (host, port, Reply::Forward(head)),
            Some(Request::Pac) => return send_pac(&mut client, caller, pinned.is_some(), shared),
            Some(Request::SetupPage) => return send_setup_page(&mut client, shared),
            None => return refuse(&mut client, "400 Bad Request", "Not a proxy request."),
        }
    };

    let proto = match &reply {
        Reply::Tunnel => "CONNECT",
        Reply::Forward(_) => "HTTP",
        Reply::Socks => "SOCKS5",
    };
    let config = shared.config();
    if let Some(pattern) = config.proxy.blocked_match(&host) {
        let reason = format!("blocked by {pattern}");
        shared.log(format_args!("{host}:{port} BLOCKED: {reason}"));
        shared.audit(
            caller,
            AuditEvent {
                action: "block",
                proto,
                host: &host,
                port,
                network: None,
                reason: Some(reason.clone()),
                user_agent,
            },
        );
        return match reply {
            Reply::Socks => client.write_all(&[5, 2, 0, 1, 0, 0, 0, 0, 0, 0]),
            _ => refuse(&mut client, "403 Forbidden", &reason),
        };
    }

    let networks = match pinned {
        Some(network) => vec![network.to_owned()],
        None => config.proxy_networks(&host, port, caller.app.as_deref()),
    };
    let mut server = match open(&host, port, &networks, caller, shared) {
        Ok((server, via)) => {
            shared.audit(
                caller,
                AuditEvent {
                    action: "allow",
                    proto,
                    host: &host,
                    port,
                    network: Some(via),
                    reason: None,
                    user_agent,
                },
            );
            server
        }
        Err(problem) => {
            shared.audit(
                caller,
                AuditEvent {
                    action: "fail",
                    proto,
                    host: &host,
                    port,
                    network: None,
                    reason: Some(problem.clone()),
                    user_agent,
                },
            );
            return match reply {
                Reply::Socks => client.write_all(&[5, 1, 0, 1, 0, 0, 0, 0, 0, 0]),
                _ => refuse(&mut client, "502 Bad Gateway", &problem),
            };
        }
    };
    match reply {
        Reply::Tunnel => client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")?,
        Reply::Forward(head) => server.write_all(&head)?,
        Reply::Socks => client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])?,
    }
    server.write_all(&early)?;
    client.set_read_timeout(None)?;
    client.set_write_timeout(None)?;
    relay(client, server)
}

fn serve_forward(
    client: TcpStream,
    caller: &Caller,
    forward: &Forward,
    shared: &Shared,
) -> io::Result<()> {
    let Some((host, port)) = forward.target() else { return Ok(()) };
    let config = shared.config();
    if let Some(pattern) = config.proxy.blocked_match(&host) {
        shared.audit(
            caller,
            AuditEvent {
                action: "block",
                proto: "FORWARD",
                host: &host,
                port,
                network: None,
                reason: Some(format!("blocked by {pattern}")),
                user_agent: None,
            },
        );
        return Ok(());
    }
    let networks = match &forward.network {
        Some(network) => vec![network.clone()],
        None => config.proxy_networks(&host, port, caller.app.as_deref()),
    };
    let _ = client.set_nodelay(true);
    match open(&host, port, &networks, caller, shared) {
        Ok((server, via)) => {
            shared.audit(
                caller,
                AuditEvent {
                    action: "allow",
                    proto: "FORWARD",
                    host: &host,
                    port,
                    network: Some(via),
                    reason: None,
                    user_agent: None,
                },
            );
            relay(client, server)
        }
        // There is no way to tell the client why, so the connection just closes.
        Err(problem) => {
            shared.audit(
                caller,
                AuditEvent {
                    action: "fail",
                    proto: "FORWARD",
                    host: &host,
                    port,
                    network: None,
                    reason: Some(problem),
                    user_agent: None,
                },
            );
            Ok(())
        }
    }
}

fn send_pac(
    client: &mut TcpStream,
    caller: &Caller,
    force_all: bool,
    shared: &Shared,
) -> io::Result<()> {
    // The address this device used to get here is one it can use for the proxy too.
    let address = client.local_addr()?;
    let address = SocketAddr::new(address.ip().to_canonical(), address.port());
    let config = shared.config();
    // App rules need every connection, because only the proxy knows which app it is from.
    let everything = force_all
        || config.proxy.default_network.is_some()
        || (caller.is_local && !config.rules.is_empty());
    let script = config.proxy.pac(address, everything);
    let answer = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\n\
         Content-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n{script}",
        script.len()
    );
    client.write_all(answer.as_bytes())
}

fn send_setup_page(client: &mut TcpStream, shared: &Shared) -> io::Result<()> {
    let local = client.local_addr()?;
    let config = shared.config();
    // Always show the main proxy port in the setup guide even if opened on a pinned port.
    let main_port =
        if config.proxy.listen.port() == 0 { local.port() } else { config.proxy.listen.port() };
    let address = SocketAddr::new(local.ip().to_canonical(), main_port);
    let body = config.proxy.setup_page(address);
    let answer = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    client.write_all(answer.as_bytes())
}
fn refuse(client: &mut TcpStream, status: &str, problem: &str) -> io::Result<()> {
    let body = format!("Wi-Fi Switcheroo: {problem}\n");
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    client.write_all(answer.as_bytes())
}

/// Reads until the empty line that ends the head, and returns where that is.
fn read_head(client: &mut TcpStream, head: &mut Vec<u8>) -> io::Result<usize> {
    let mut chunk = [0; 4096];
    while head.len() < MAX_HEAD {
        let read = client.read(&mut chunk)?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        // The empty line may have started in the previous chunk.
        let start = head.len().saturating_sub(3);
        head.extend_from_slice(&chunk[..read]);
        if let Some(at) = head[start..].windows(4).position(|w| w == b"\r\n\r\n") {
            return Ok(start + at + 4);
        }
    }
    Err(io::ErrorKind::InvalidData.into())
}

enum Socks {
    Connect(String, u16),
    /// The address in the request only says where the packets will come from.
    Udp,
}

fn read_socks(client: &mut TcpStream) -> io::Result<Socks> {
    let bad = || io::Error::from(io::ErrorKind::InvalidData);
    let mut start = [0; 2];
    client.read_exact(&mut start)?;
    let mut methods = vec![0; start[1] as usize];
    client.read_exact(&mut methods)?;
    if !methods.contains(&0) {
        client.write_all(&[5, 0xFF])?;
        return Err(bad());
    }
    client.write_all(&[5, 0])?;
    let mut request = [0; 4];
    client.read_exact(&mut request)?;
    let host = match request[3] {
        1 => {
            let mut address = [0; 4];
            client.read_exact(&mut address)?;
            Ipv4Addr::from(address).to_string()
        }
        3 => {
            let mut length = [0];
            client.read_exact(&mut length)?;
            let mut name = vec![0; length[0] as usize];
            client.read_exact(&mut name)?;
            String::from_utf8(name).map_err(|_| bad())?
        }
        _ => {
            client.write_all(&[5, 8, 0, 1, 0, 0, 0, 0, 0, 0])?;
            return Err(bad());
        }
    };
    let mut port = [0; 2];
    client.read_exact(&mut port)?;
    match request[1] {
        1 => Ok(Socks::Connect(host, u16::from_be_bytes(port))),
        3 => Ok(Socks::Udp),
        _ => {
            client.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0])?;
            Err(bad())
        }
    }
}

/// Where a destination is, and how to get there.
struct Target {
    addresses: Vec<Ipv4Addr>,
    adapter: Option<Adapter>,
    /// For messages.
    via: String,
}

fn find(
    host: &str,
    networks: &[String],
    caller: &Caller,
    shared: &Shared,
) -> Result<Target, String> {
    let link = if networks.is_empty() {
        None
    } else {
        Some(shared.links.get(networks, &shared.config().proxy_needs())?)
    };
    let via = link.as_ref().map_or("default route".to_owned(), |link| {
        format!("{} ({})", link.network, link.adapter.name)
    });
    let adapter = link.map(|link| link.adapter);
    let addresses = net::resolve(host, adapter.as_ref())
        .map_err(|e| format!("cannot look up {host} through {via}: {e}"))?;
    if !caller.is_local && addresses.iter().any(|a| is_this_pc(*a)) {
        return Err("other devices cannot reach this PC through the proxy".into());
    }
    Ok(Target { addresses, adapter, via })
}

/// Connects to the destination through one of `networks`, returning the stream and route label.
fn open(
    host: &str,
    port: u16,
    networks: &[String],
    caller: &Caller,
    shared: &Shared,
) -> Result<(TcpStream, String), String> {
    let connect = || {
        let target = find(host, networks, caller, shared)?;
        let mut problem = String::new();
        for address in target.addresses.iter().take(3) {
            let address = SocketAddrV4::new(*address, port);
            match net::connect(address, target.adapter.as_ref(), CONNECT) {
                Ok(server) => {
                    let _ = server.set_nodelay(true);
                    shared.log(format_args!("{host}:{port} -> {}", target.via));
                    return Ok((server, target.via));
                }
                Err(e) => problem = format!("cannot reach {host} through {}: {e}", target.via),
            }
        }
        Err(problem)
    };
    connect().inspect_err(|problem| shared.log(format_args!("{host}:{port} FAILED: {problem}")))
}

/// Relays UDP packets until the client closes its TCP connection.
fn serve_udp(
    mut client: TcpStream,
    caller: &Caller,
    pinned: Option<&str>,
    shared: &Shared,
) -> io::Result<()> {
    let IpAddr::V4(address) = client.local_addr()?.ip().to_canonical() else {
        return client.write_all(&[5, 8, 0, 1, 0, 0, 0, 0, 0, 0]);
    };
    let inside = UdpSocket::bind((address, 0))?;
    inside.set_read_timeout(Some(UDP_CHECK))?;
    let mut answer = vec![5, 0, 0, 1];
    answer.extend(address.octets());
    answer.extend(inside.local_addr()?.port().to_be_bytes());
    client.write_all(&answer)?;
    client.set_read_timeout(None)?;
    net::keep_alive(&client)?;

    let relay = UdpRelay { inside, client: OnceLock::new(), done: AtomicBool::new(false) };
    thread::scope(|scope| {
        let started =
            thread::Builder::new().spawn_scoped(scope, || relay.run(scope, caller, pinned, shared));
        if started.is_ok() {
            let mut unused = [0; 256];
            while client.read(&mut unused).is_ok_and(|read| read > 0) {}
        }
        relay.done.store(true, Ordering::SeqCst);
    });
    Ok(())
}

struct UdpRelay {
    /// The socket the client sends to.
    inside: UdpSocket,
    /// Where the client sends from, known after its first packet.
    client: OnceLock<SocketAddr>,
    done: AtomicBool,
}

/// Where packets for one destination go, or since when it cannot be reached.
type UdpTarget = Result<(Arc<UdpSocket>, SocketAddrV4), Instant>;

impl UdpRelay {
    fn is_done(&self, shared: &Shared) -> bool {
        self.done.load(Ordering::SeqCst) || shared.stopping.load(Ordering::SeqCst)
    }

    /// Passes packets from the client on.
    fn run<'scope>(
        &'scope self,
        scope: &'scope Scope<'scope, '_>,
        caller: &Caller,
        pinned: Option<&str>,
        shared: &'scope Shared,
    ) {
        let mut targets: HashMap<(String, u16), UdpTarget> = HashMap::new();
        // One socket per adapter, so all packets of a call come from the same port.
        let mut outside: Vec<(Option<Adapter>, Arc<UdpSocket>)> = Vec::new();
        let mut buffer = vec![0; 65536];
        while !self.is_done(shared) {
            let (length, from) = match self.inside.recv_from(&mut buffer) {
                Ok(received) => received,
                Err(error) if is_harmless(&error) => continue,
                Err(_) => return,
            };
            if from.ip() != caller.address || *self.client.get_or_init(|| from) != from {
                continue;
            }
            let Some((host, port, data)) = parse_udp(&buffer[..length]) else { continue };
            let key = (host, port);
            let is_known = match targets.get(&key) {
                Some(Ok(_)) => true,
                Some(Err(since)) => since.elapsed() < UDP_AGAIN,
                None => false,
            };
            if !is_known {
                if targets.len() >= MAX_UDP_TARGETS {
                    targets.clear();
                }
                let target = self.open(scope, &key.0, port, &mut outside, caller, pinned, shared);
                let target = target.map_err(|problem| {
                    shared.log(format_args!("udp {}:{port} FAILED: {problem}", key.0));
                    Instant::now()
                });
                targets.insert(key.clone(), target);
            }
            if let Some(Ok((socket, address))) = targets.get(&key)
                && socket.send_to(data, address).is_err_and(|e| !is_harmless(&e))
            {
                // The adapter may have a new address, so look again next time.
                targets.remove(&key);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn open<'scope>(
        &'scope self,
        scope: &'scope Scope<'scope, '_>,
        host: &str,
        port: u16,
        outside: &mut Vec<(Option<Adapter>, Arc<UdpSocket>)>,
        caller: &Caller,
        pinned: Option<&str>,
        shared: &'scope Shared,
    ) -> Result<(Arc<UdpSocket>, SocketAddrV4), String> {
        let config = shared.config();
        if let Some(pattern) = config.proxy.blocked_match(host) {
            let reason = format!("blocked by {pattern}");
            shared.audit(
                caller,
                AuditEvent {
                    action: "block",
                    proto: "UDP",
                    host,
                    port,
                    network: None,
                    reason: Some(reason.clone()),
                    user_agent: None,
                },
            );
            return Err(reason);
        }
        let networks = match pinned {
            Some(network) => vec![network.to_owned()],
            None => config.proxy_networks(host, port, caller.app.as_deref()),
        };
        let target = match find(host, &networks, caller, shared) {
            Ok(target) => target,
            Err(problem) => {
                shared.audit(
                    caller,
                    AuditEvent {
                        action: "fail",
                        proto: "UDP",
                        host,
                        port,
                        network: None,
                        reason: Some(problem.clone()),
                        user_agent: None,
                    },
                );
                return Err(problem);
            }
        };
        let address = target.addresses.first().ok_or("the name has no address")?;
        let address = SocketAddrV4::new(*address, port);
        shared.log(format_args!("udp {host}:{port} -> {}", target.via));
        shared.audit(
            caller,
            AuditEvent {
                action: "allow",
                proto: "UDP",
                host,
                port,
                network: Some(target.via),
                reason: None,
                user_agent: None,
            },
        );
        if let Some((_, socket)) = outside.iter().find(|(adapter, _)| *adapter == target.adapter) {
            return Ok((socket.clone(), address));
        }
        let start = || {
            let socket = Arc::new(net::udp(target.adapter.as_ref())?);
            socket.set_read_timeout(Some(UDP_CHECK))?;
            let for_thread = socket.clone();
            thread::Builder::new()
                .spawn_scoped(scope, move || self.send_back(&for_thread, shared))?;
            Ok(socket)
        };
        let socket = start().map_err(|e: io::Error| e.to_string())?;
        outside.push((target.adapter, socket.clone()));
        Ok((socket, address))
    }

    /// Passes answers back to the client.
    fn send_back(&self, outside: &UdpSocket, shared: &Shared) {
        const HEADER: usize = 10;
        let mut buffer = vec![0; HEADER + 65536];
        while !self.is_done(shared) {
            match outside.recv_from(&mut buffer[HEADER..]) {
                Ok((length, SocketAddr::V4(from))) => {
                    buffer[..HEADER].copy_from_slice(&udp_header(from));
                    if let Some(client) = self.client.get() {
                        let _ = self.inside.send_to(&buffer[..HEADER + length], client);
                    }
                }
                Ok(_) => {}
                Err(error) if is_harmless(&error) => {}
                Err(_) => return,
            }
        }
    }
}

/// True for a timeout, and for the news that an earlier UDP packet was not delivered.
fn is_harmless(error: &io::Error) -> bool {
    use io::ErrorKind::{ConnectionReset, TimedOut, WouldBlock};
    matches!(error.kind(), ConnectionReset | TimedOut | WouldBlock)
}
/// True for addresses that would let another device reach services on this PC.
fn is_this_pc(address: Ipv4Addr) -> bool {
    address.is_loopback()
        || address.is_unspecified()
        || address.is_link_local()
        || address.is_multicast()
        || address.is_broadcast()
        // If the list is not available, refuse.
        || net::adapters().map_or(true, |all| all.iter().any(|a| a.address == address))
}

/// Copies in both directions until both sides are done.
fn relay(client: TcpStream, server: TcpStream) -> io::Result<()> {
    net::keep_alive(&client)?;
    let (client_in, server_out) = (client.try_clone()?, server.try_clone()?);
    let upload = thread::Builder::new().spawn(move || copy(client_in, server_out))?;
    copy(server, client);
    let _ = upload.join();
    Ok(())
}

fn copy(mut from: TcpStream, mut to: TcpStream) {
    if io::copy(&mut from, &mut to).is_ok() {
        // The other direction may still have data.
        let _ = to.shutdown(Shutdown::Write);
    } else {
        let _ = from.shutdown(Shutdown::Both);
        let _ = to.shutdown(Shutdown::Both);
    }
}

/// A Wi-Fi network that is up, and the adapter it is on.
#[derive(Clone)]
struct Link {
    network: String,
    adapter: Adapter,
}

/// Finds the adapter for a network, and joins the network if an adapter is free.
#[derive(Default)]
struct Links {
    state: Mutex<LinkState>,
}

#[derive(Default)]
struct LinkState {
    links: Vec<Link>,
    read_at: Option<Instant>,
    /// When each network that was down was last tried.
    tried: HashMap<String, Instant>,
    /// Set once Windows was told to connect during the current try.
    joining: bool,
    scanned_at: Option<Instant>,
}

impl Links {
    fn lock(&self) -> MutexGuard<'_, LinkState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, networks: &[String], needed: &[String]) -> Result<Link, String> {
        let names = networks.join(", ");
        loop {
            {
                let mut state = self.lock();
                let refresh = state.read_at.is_none_or(|at| at.elapsed() >= FRESH);
                if refresh || state.find(networks).is_none() {
                    state.read().map_err(|e| format!("cannot read the Wi-Fi state: {e}"))?;
                }
                if let Some(link) = state.find(networks) {
                    state.tried.remove(&link.network);
                    return Ok(link);
                }
                if !state.join(&networks[0], needed) {
                    return Err(format!("no Wi-Fi adapter is connected to {names}"));
                }
            }
            thread::sleep(Duration::from_millis(300));
        }
    }
}

impl LinkState {
    fn find(&self, networks: &[String]) -> Option<Link> {
        networks.iter().find_map(|name| self.links.iter().find(|l| l.network == *name)).cloned()
    }

    fn read(&mut self) -> Result<(), String> {
        let wifi = Wifi::open().map_err(|e| e.to_string())?;
        let adapters = net::adapters().map_err(|e| e.to_string())?;
        self.links = wifi
            .links()
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter_map(|(id, connection)| {
                // Without an address the connection is not ready for use yet.
                let adapter =
                    adapters.iter().find(|a| a.id == id && !a.address.is_link_local())?.clone();
                Some(Link { network: connection?.profile, adapter })
            })
            .collect();
        self.read_at = Some(Instant::now());
        Ok(())
    }

    /// Works on bringing `network` up. Returns false if there is no point in waiting.
    fn join(&mut self, network: &str, needed: &[String]) -> bool {
        // One at a time, so two networks do not fight over the same adapter.
        if self.tried.iter().any(|(name, at)| name != network && at.elapsed() < JOIN) {
            return true;
        }
        match self.tried.get(network).map(Instant::elapsed) {
            Some(elapsed) if elapsed < JOIN => {}
            Some(elapsed) if elapsed < JOIN_AGAIN => return false,
            _ => {
                self.tried.insert(network.to_owned(), Instant::now());
                self.joining = false;
            }
        }
        if self.joining {
            return true;
        }
        let Ok(wifi) = Wifi::open() else { return false };
        let Ok(links) = wifi.links() else { return false };
        let current: Vec<Option<String>> =
            links.iter().map(|(_, c)| c.as_ref().map(|c| c.profile.clone())).collect();
        // It is connected but has no address yet.
        if current.iter().flatten().any(|name| name == network) {
            return true;
        }
        let Some(free) = free_adapter(&current, needed) else { return false };
        let id = &links[free].0;
        // Never drop a working connection for a network that is not there.
        let in_range = wifi.in_range_on(id).is_ok_and(|all| all.iter().any(|n| n == network));
        if in_range {
            self.joining = wifi.connect_on(id, network).is_ok();
        } else if self.scanned_at.is_none_or(|at| at.elapsed() >= SCAN_AGAIN) {
            self.scanned_at = Some(Instant::now());
            let _ = wifi.scan_on(id);
        }
        true
    }
}

/// Runs only the proxy, in the foreground, and prints where each connection goes.
pub fn run_alone(mut config: Config) -> io::Result<()> {
    config.proxy.enabled = true;
    warn_if_open(&config.proxy);
    let proxy = Proxy::start(config, true)?;
    println!("proxy listening on {}", proxy.address());
    proxy.wait();
    Ok(())
}

fn warn_if_open(proxy: &ProxyConfig) {
    if !proxy.listen.ip().is_loopback() && proxy.clients.is_empty() {
        println!("note: `clients` is empty, so only this PC can use the proxy");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proxy(config: Config) -> Proxy {
        let listen = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let proxy = ProxyConfig { listen, ..config.proxy.clone() };
        Proxy::start(Config { proxy, ..config }, false).unwrap()
    }

    /// Answers one connection with whatever it received.
    fn echo_server() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut all = Vec::new();
            stream.read_to_end(&mut all).unwrap();
            stream.write_all(&all).unwrap();
        });
        address
    }

    fn exchange(proxy: &Proxy, parts: &[&[u8]]) -> Vec<u8> {
        let mut stream = TcpStream::connect(proxy.address()).unwrap();
        for part in parts {
            stream.write_all(part).unwrap();
        }
        stream.shutdown(Shutdown::Write).unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).unwrap();
        answer
    }

    #[test]
    fn tunnels_http_connect() {
        let (proxy, server) = (proxy(Config::default()), echo_server());
        let head = format!("CONNECT {server} HTTP/1.1\r\n\r\n");
        let answer = exchange(&proxy, &[head.as_bytes(), b"hello"]);
        assert_eq!(answer, b"HTTP/1.1 200 Connection established\r\n\r\nhello");
    }

    #[test]
    fn tunnels_socks5() {
        let (proxy, server) = (proxy(Config::default()), echo_server());
        let mut request = vec![5, 1, 0, 5, 1, 0, 1, 127, 0, 0, 1];
        request.extend(server.port().to_be_bytes());
        let answer = exchange(&proxy, &[&request, b"hello"]);
        assert_eq!(answer, b"\x05\x00\x05\x00\x00\x01\x00\x00\x00\x00\x00\x00hello");
    }

    #[test]
    fn relays_udp() {
        let echo = UdpSocket::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(server) = echo.local_addr().unwrap() else { panic!() };
        thread::spawn(move || {
            let mut buffer = [0; 100];
            for _ in 0..2 {
                let (length, from) = echo.recv_from(&mut buffer).unwrap();
                echo.send_to(&buffer[..length], from).unwrap();
            }
        });
        let proxy = proxy(Config::default());
        let mut control = TcpStream::connect(proxy.address()).unwrap();
        control.write_all(&[5, 1, 0, 5, 3, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
        let mut answer = [0; 12];
        control.read_exact(&mut answer).unwrap();
        assert_eq!(answer[..10], [5, 0, 5, 0, 0, 1, 127, 0, 0, 1]);
        let relay = (Ipv4Addr::LOCALHOST, u16::from_be_bytes([answer[10], answer[11]]));

        let mut packet = udp_header(server).to_vec();
        packet.extend(b"hello");
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        for _ in 0..2 {
            client.send_to(&packet, relay).unwrap();
            let mut buffer = [0; 100];
            let length = client.recv(&mut buffer).unwrap();
            assert_eq!(buffer[..length], packet);
        }

        // The relay ends together with the TCP connection.
        drop(control);
        let end = Instant::now() + Duration::from_secs(5);
        while proxy.shared.active.load(Ordering::SeqCst) > 0 {
            assert!(Instant::now() < end, "the relay is still running");
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn forwards_a_port() {
        let server = echo_server();
        // Any free port. It is only known after listening, so take one and give it back.
        let listen = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let mut config = Config::default();
        config.proxy.forwards = vec![Forward { listen, to: server.to_string(), network: None }];
        let _proxy = proxy(config.clone());
        let mut stream = TcpStream::connect(listen).unwrap();
        stream.write_all(b"select 1").unwrap();
        stream.shutdown(Shutdown::Write).unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).unwrap();
        assert_eq!(answer, b"select 1");

        config.proxy.listen = "127.0.0.1:0".parse().unwrap();
        config.proxy.forwards[0].to = "no-port".into();
        assert!(Proxy::start(config, false).is_err());
    }

    #[test]
    fn serves_automatic_settings_and_setup_page() {
        let proxy = proxy(Config::default());
        let pac =
            String::from_utf8(exchange(&proxy, &[b"GET /proxy.pac HTTP/1.1\r\nHost: x\r\n\r\n"]))
                .unwrap();
        assert!(pac.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(pac.contains("application/x-ns-proxy-autoconfig"));
        assert!(pac.contains(&format!("PROXY {}", proxy.address())));

        let page =
            String::from_utf8(exchange(&proxy, &[b"GET / HTTP/1.1\r\nHost: x\r\n\r\n"])).unwrap();
        assert!(page.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(page.contains("text/html"));
        assert!(page.contains(&format!("http://{}/proxy.pac", proxy.address())));
    }

    #[test]
    fn listens_on_pinned_ports() {
        let listen = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let mut config = Config::default();
        config.proxy.ports = vec![PinnedPort { listen, network: "Office-Dev".into() }];
        let _proxy = proxy(config);
        let mut stream = TcpStream::connect(listen).unwrap();
        stream.write_all(b"GET /proxy.pac HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        stream.shutdown(Shutdown::Write).unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).unwrap();
        let text = String::from_utf8(answer).unwrap();
        assert!(text.contains(&format!("PROXY {listen}")));
        assert!(text.ends_with("return proxy;\n}\n"));
    }

    #[test]
    fn stops_listening_when_dropped() {
        let proxy = proxy(Config::default());
        let address = proxy.address();
        drop(proxy);
        assert!(TcpListener::bind(address).is_ok());
    }

    #[test]
    fn guards_this_pc_from_other_devices() {
        assert!(is_this_pc(Ipv4Addr::LOCALHOST));
        assert!(is_this_pc(Ipv4Addr::UNSPECIFIED));
        assert!(is_this_pc(Ipv4Addr::new(169, 254, 1, 1)));
        assert!(!is_this_pc(Ipv4Addr::new(93, 184, 216, 34)));
    }

    #[test]
    fn blocks_restricted_destinations() {
        let mut config = Config::default();
        config.proxy.blocked_hosts = vec!["*.restricted.example".into()];
        let proxy = proxy(config);
        let answer = String::from_utf8(exchange(
            &proxy,
            &[b"CONNECT secret.restricted.example:443 HTTP/1.1\r\n\r\n"],
        ))
        .unwrap();
        assert!(answer.starts_with("HTTP/1.1 403 Forbidden\r\n"));
        assert!(answer.contains("blocked by *.restricted.example"));
    }
}
