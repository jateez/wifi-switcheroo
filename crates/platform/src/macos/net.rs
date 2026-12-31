//! Connections and per-adapter name lookups on macOS (`IP_BOUND_IF`).

use std::collections::HashMap;
use std::ffi::CStr;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, ToSocketAddrs, UdpSocket};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::process::Command;
use std::ptr;
use std::time::Duration;

use socket2::{Domain, Protocol, Socket, TcpKeepalive, Type};

const KEEPALIVE: Duration = Duration::from_secs(60);
const DNS_TIMEOUT: Duration = Duration::from_secs(3);

/// A network adapter that has an IPv4 address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapter {
    /// BSD interface name such as `en0`, matching `wifi::Wifi::links`.
    pub id: String,
    /// Human-readable hardware port name such as `Wi-Fi`.
    pub name: String,
    pub index: u32,
    pub address: Ipv4Addr,
}

pub fn adapters() -> io::Result<Vec<Adapter>> {
    let port_names = hardware_port_names();
    let mut raw: *mut libc::ifaddrs = ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut raw) } != 0 {
        return Err(io::Error::last_os_error());
    }
    struct Guard(*mut libc::ifaddrs);
    impl Drop for Guard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { libc::freeifaddrs(self.0) };
            }
        }
    }
    let _guard = Guard(raw);

    let mut found = Vec::new();
    let mut cursor = raw;
    while let Some(ifa) = unsafe { cursor.as_ref() } {
        cursor = ifa.ifa_next;
        if ifa.ifa_addr.is_null() || ifa.ifa_name.is_null() {
            continue;
        }
        if (ifa.ifa_flags as i32 & libc::IFF_UP) == 0 {
            continue;
        }
        let family = unsafe { (*ifa.ifa_addr).sa_family as i32 };
        if family != libc::AF_INET {
            continue;
        }
        let id = unsafe { CStr::from_ptr(ifa.ifa_name) }.to_string_lossy().into_owned();
        let index = unsafe { libc::if_nametoindex(ifa.ifa_name) };
        if index == 0 {
            continue;
        }
        let sin = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in) };
        let address = Ipv4Addr::from(sin.sin_addr.s_addr.to_ne_bytes());
        let name = port_names.get(&id).cloned().unwrap_or_else(|| id.clone());
        found.push(Adapter { id, name, index, address });
    }
    Ok(found)
}

/// True when macOS Internet Sharing (`bridge100`) or a `192.168.137.1` hotspot is up.
pub fn hotspot_active() -> bool {
    adapters().is_ok_and(|all| {
        all.iter().any(|a| {
            a.id == "bridge100"
                || a.address == Ipv4Addr::new(192, 168, 137, 1)
                || a.address == Ipv4Addr::new(192, 168, 2, 1)
        })
    })
}

/// Looks up a name with the DNS servers of `adapter`, or the system resolver without one.
pub fn resolve(host: &str, adapter: Option<&Adapter>) -> io::Result<Vec<Ipv4Addr>> {
    if let Ok(address) = host.parse() {
        return Ok(vec![address]);
    }
    if let Some(adapter) = adapter {
        let servers = dns_servers_for(&adapter.id);
        let mut last_err = None;
        for server in servers {
            match dns_query_a(host, server, adapter) {
                Ok(ips) if !ips.is_empty() => return Ok(ips),
                Ok(_) => {}
                Err(e) => last_err = Some(e),
            }
        }
        if let Some(err) = last_err {
            // Fall back to system resolver only when per-interface DNS failed to answer.
            if let Ok(ips) = system_resolve(host) {
                return Ok(ips);
            }
            return Err(err);
        }
    }
    system_resolve(host)
}

fn system_resolve(host: &str) -> io::Result<Vec<Ipv4Addr>> {
    let found: Vec<Ipv4Addr> = (host, 0)
        .to_socket_addrs()?
        .filter_map(|a| if let SocketAddr::V4(a) = a { Some(*a.ip()) } else { None })
        .collect();
    if found.is_empty() { Err(io::Error::other("the name has no IPv4 address")) } else { Ok(found) }
}

/// Connects through `adapter` using `IP_BOUND_IF`, or the default route without one.
pub fn connect(
    to: SocketAddrV4,
    adapter: Option<&Adapter>,
    timeout: Duration,
) -> io::Result<TcpStream> {
    let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
    if let Some(adapter) = adapter {
        socket.bind(&SocketAddrV4::new(adapter.address, 0).into())?;
        bind_interface(&socket, adapter)?;
    }
    socket.connect_timeout(&to.into(), timeout)?;
    let stream = TcpStream::from(socket);
    keep_alive(&stream)?;
    Ok(stream)
}

/// A UDP socket bound to `adapter` using `IP_BOUND_IF`, or the default route without one.
pub fn udp(adapter: Option<&Adapter>) -> io::Result<UdpSocket> {
    let address = adapter.map_or(Ipv4Addr::UNSPECIFIED, |adapter| adapter.address);
    let socket = UdpSocket::bind((address, 0))?;
    if let Some(adapter) = adapter {
        bind_interface(&socket, adapter)?;
    }
    Ok(socket)
}

fn bind_interface(socket: &impl AsRawFd, adapter: &Adapter) -> io::Result<()> {
    let index = adapter.index;
    let ret = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::IPPROTO_IP,
            libc::IP_BOUND_IF,
            (&index as *const u32).cast(),
            size_of::<u32>() as libc::socklen_t,
        )
    };
    if ret == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Notices when the other side disappears without closing the connection.
pub fn keep_alive(stream: &TcpStream) -> io::Result<()> {
    let settings = TcpKeepalive::new().with_time(KEEPALIVE).with_interval(KEEPALIVE / 6);
    socket2::SockRef::from(stream).set_tcp_keepalive(&settings)
}

/// Looks up the hardware MAC address of a LAN/hotspot IPv4 device via macOS `arp -n`.
pub fn mac_of(ip: Ipv4Addr) -> Option<String> {
    if ip.is_loopback() || ip.is_unspecified() {
        return None;
    }
    let output = Command::new("arp").args(["-n", &ip.to_string()]).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let after_at = text.split(" at ").nth(1)?;
    let raw_mac = after_at.split_whitespace().next()?;
    if raw_mac.eq_ignore_ascii_case("(incomplete)") {
        return None;
    }
    let parts: Vec<String> = raw_mac
        .split(':')
        .map(|part| {
            let val = u8::from_str_radix(part, 16).ok()?;
            Some(format!("{val:02x}"))
        })
        .collect::<Option<Vec<_>>>()?;
    (parts.len() == 6).then(|| parts.join(":"))
}

/// Best-effort reverse lookup (mDNS / PTR) for a LAN IPv4 device name.
pub fn hostname_of(ip: Ipv4Addr) -> Option<String> {
    if ip.is_loopback() || ip.is_unspecified() {
        return None;
    }
    let mut sa: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    sa.sin_len = size_of::<libc::sockaddr_in>() as u8;
    sa.sin_family = libc::AF_INET as libc::sa_family_t;
    sa.sin_addr.s_addr = u32::from_ne_bytes(ip.octets());
    let mut host = [0 as libc::c_char; 256];
    let status = unsafe {
        libc::getnameinfo(
            (&sa as *const libc::sockaddr_in).cast::<libc::sockaddr>(),
            size_of::<libc::sockaddr_in>() as libc::socklen_t,
            host.as_mut_ptr(),
            host.len() as libc::socklen_t,
            ptr::null_mut(),
            0,
            libc::NI_NAMEREQD,
        )
    };
    if status != 0 {
        return None;
    }
    let name = unsafe { CStr::from_ptr(host.as_ptr()) }.to_string_lossy();
    let trimmed = name.trim().trim_end_matches('.');
    if trimmed.is_empty() || trimmed == ip.to_string() { None } else { Some(trimmed.to_owned()) }
}

/// Best-effort lookup of the local process that opened a loopback TCP connection.
pub fn program_of(local: SocketAddrV4, _remote: SocketAddrV4) -> Option<PathBuf> {
    let target = format!("TCP@{}:{}", local.ip(), local.port());
    let output = Command::new("lsof").args(["-nP", "-i", &target, "-F", "p"]).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let pid: i32 = text
        .lines()
        .find_map(|line| line.strip_prefix('p').and_then(|rest| rest.trim().parse().ok()))?;
    let ps = Command::new("ps").args(["-p", &pid.to_string(), "-o", "comm="]).output().ok()?;
    let comm = String::from_utf8_lossy(&ps.stdout).trim().to_owned();
    if comm.is_empty() {
        return None;
    }
    let path = PathBuf::from(&comm);
    // Walk up to `.app` bundle when available so it matches app rules.
    for ancestor in path.ancestors() {
        if ancestor.extension().is_some_and(|e| e.eq_ignore_ascii_case("app")) {
            return Some(ancestor.to_path_buf());
        }
    }
    Some(path)
}

pub(super) fn hardware_port_names() -> HashMap<String, String> {
    let Ok(output) = Command::new("networksetup").arg("-listallhardwareports").output() else {
        return HashMap::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut map = HashMap::new();
    let mut current_port: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(port) = trimmed.strip_prefix("Hardware Port:") {
            current_port = Some(port.trim().to_owned());
        } else if let Some(dev) = trimmed.strip_prefix("Device:") {
            if let Some(port) = current_port.take() {
                map.insert(dev.trim().to_owned(), port);
            }
        }
    }
    map
}

fn dns_servers_for(iface: &str) -> Vec<Ipv4Addr> {
    let mut servers = Vec::new();
    if let Ok(out) =
        Command::new("ipconfig").args(["getoption", iface, "domain_name_server"]).output()
    {
        for token in
            String::from_utf8_lossy(&out.stdout).split(|c: char| c.is_whitespace() || c == ',')
        {
            if let Ok(ip) = token.trim().parse::<Ipv4Addr>()
                && !servers.contains(&ip)
            {
                servers.push(ip);
            }
        }
    }
    if servers.is_empty()
        && let Ok(out) = Command::new("ipconfig").args(["getsummary", iface]).output()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            if let Some(idx) = line.find("ServerAddresses")
                && let Some(rest) = line.get(idx..)
            {
                for token in rest.split(|c: char| !c.is_ascii_digit() && c != '.') {
                    if let Ok(ip) = token.parse::<Ipv4Addr>()
                        && !servers.contains(&ip)
                    {
                        servers.push(ip);
                    }
                }
            }
        }
    }
    servers
}

/// Sends a minimal RFC 1035 DNS A-record query over a UDP socket pinned to `adapter`.
fn dns_query_a(host: &str, server: Ipv4Addr, adapter: &Adapter) -> io::Result<Vec<Ipv4Addr>> {
    let query = build_dns_query(host, 0x5357)?;
    let sock = udp(Some(adapter))?;
    sock.set_read_timeout(Some(DNS_TIMEOUT))?;
    sock.set_write_timeout(Some(DNS_TIMEOUT))?;
    sock.send_to(&query, SocketAddrV4::new(server, 53))?;
    let mut resp = [0u8; 1500];
    let len = sock.recv(&mut resp)?;
    parse_dns_a_response(&resp[..len], 0x5357)
}

fn build_dns_query(host: &str, txid: u16) -> io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(64);
    buf.extend_from_slice(&txid.to_be_bytes());
    buf.extend_from_slice(&[0x01, 0x00]); // RD=1
    buf.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
    buf.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    for label in host.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid DNS hostname"));
        }
        buf.push(label.len() as u8);
        buf.extend_from_slice(label.as_bytes());
    }
    buf.push(0);
    buf.extend_from_slice(&1u16.to_be_bytes()); // QTYPE = A
    buf.extend_from_slice(&1u16.to_be_bytes()); // QCLASS = IN
    Ok(buf)
}

fn parse_dns_a_response(packet: &[u8], expected_txid: u16) -> io::Result<Vec<Ipv4Addr>> {
    if packet.len() < 12 {
        return Err(io::Error::other("short DNS response"));
    }
    let txid = u16::from_be_bytes([packet[0], packet[1]]);
    if txid != expected_txid {
        return Err(io::Error::other("DNS transaction id mismatch"));
    }
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]);
    let ancount = u16::from_be_bytes([packet[6], packet[7]]);
    let mut pos = 12usize;
    for _ in 0..qdcount {
        pos = skip_dns_name(packet, pos)?;
        pos = pos
            .checked_add(4)
            .filter(|&p| p <= packet.len())
            .ok_or_else(|| io::Error::other("truncated DNS question"))?;
    }
    let mut ips = Vec::new();
    for _ in 0..ancount {
        pos = skip_dns_name(packet, pos)?;
        if pos + 10 > packet.len() {
            break;
        }
        let rtype = u16::from_be_bytes([packet[pos], packet[pos + 1]]);
        let rdlen = u16::from_be_bytes([packet[pos + 8], packet[pos + 9]]) as usize;
        pos += 10;
        if pos + rdlen > packet.len() {
            break;
        }
        if rtype == 1 && rdlen == 4 {
            ips.push(Ipv4Addr::new(packet[pos], packet[pos + 1], packet[pos + 2], packet[pos + 3]));
        }
        pos += rdlen;
    }
    Ok(ips)
}

fn skip_dns_name(packet: &[u8], mut pos: usize) -> io::Result<usize> {
    let mut hops = 0usize;
    while pos < packet.len() {
        let len = packet[pos];
        if len == 0 {
            return Ok(pos + 1);
        }
        if (len & 0xC0) == 0xC0 {
            return pos
                .checked_add(2)
                .filter(|&p| p <= packet.len())
                .ok_or_else(|| io::Error::other("truncated DNS pointer"));
        }
        pos = pos
            .checked_add(1 + len as usize)
            .filter(|&p| p <= packet.len())
            .ok_or_else(|| io::Error::other("truncated DNS label"))?;
        hops += 1;
        if hops > 128 {
            return Err(io::Error::other("DNS name loop"));
        }
    }
    Err(io::Error::other("unterminated DNS name"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_parses_dns_a_packet() {
        let query = build_dns_query("example.com", 0x1234).unwrap();
        assert_eq!(&query[0..2], &[0x12, 0x34]);
        // Append a minimal A-record answer pointing to offset 12 (0xC00C) -> 93.184.216.34
        let mut resp = query.clone();
        resp[2] = 0x81;
        resp[3] = 0x80;
        resp[7] = 1; // ANCOUNT=1
        resp.extend_from_slice(&[0xC0, 0x0C, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 93, 184, 216, 34]);
        let ips = parse_dns_a_response(&resp, 0x1234).unwrap();
        assert_eq!(ips, vec![Ipv4Addr::new(93, 184, 216, 34)]);
    }
}
