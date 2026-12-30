//! Connections and name lookups through one chosen network adapter.

use std::fmt::Write as _;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, ToSocketAddrs, UdpSocket};
use std::os::windows::io::AsRawSocket;
use std::path::PathBuf;
use std::ptr;
use std::time::Duration;

use socket2::{Domain, Protocol, Socket, TcpKeepalive, Type};
use windows::Win32::NetworkManagement::Dns::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::Networking::WinSock::{
    AF_INET, GetNameInfoW, IP_UNICAST_IF, IPPROTO_IP, SOCKADDR, SOCKADDR_IN, SOCKET, setsockopt,
    socklen_t,
};
use windows::core::{HSTRING, PCWSTR};

use super::foreground::process_path;
use super::from_wide;

const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const TYPE_A: u16 = 1;
const NI_NAMEREQD_FLAG: i32 = 0x04;
const KEEPALIVE: Duration = Duration::from_secs(60);

/// A network adapter that has an IPv4 address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapter {
    /// Uppercase, without braces.
    pub id: String,
    /// The name Windows shows, such as `Wi-Fi 2`.
    pub name: String,
    pub index: u32,
    pub address: Ipv4Addr,
}

/// Grows a buffer until the API accepts it. It is made of `u64` for alignment.
fn fill(too_small: u32, mut call: impl FnMut(*mut u64, &mut u32) -> u32) -> io::Result<Vec<u64>> {
    let mut size = 16 * 1024;
    // The table can grow between two calls.
    for _ in 0..5 {
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        match call(buffer.as_mut_ptr(), &mut size) {
            0 => return Ok(buffer),
            code if code == too_small => {}
            code => return Err(io::Error::from_raw_os_error(code as i32)),
        }
    }
    Err(io::Error::other("the network table keeps growing"))
}

pub fn adapters() -> io::Result<Vec<Adapter>> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let buffer = fill(ERROR_BUFFER_OVERFLOW, |data, size| unsafe {
        GetAdaptersAddresses(AF_INET.0 as u32, flags, None, Some(data.cast()), size)
    })?;
    let mut found = Vec::new();
    let mut next = buffer.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    // The items point at each other and at strings, all inside `buffer`.
    while let Some(adapter) = unsafe { next.as_ref() } {
        next = adapter.Next;
        let Some(unicast) = (unsafe { adapter.FirstUnicastAddress.as_ref() }) else { continue };
        let Some(address) =
            (unsafe { (unicast.Address.lpSockaddr as *const SOCKADDR_IN).as_ref() })
        else {
            continue;
        };
        unsafe {
            let id = adapter.AdapterName.to_string().unwrap_or_default();
            found.push(Adapter {
                id: id.trim_matches(['{', '}']).to_ascii_uppercase(),
                name: adapter.FriendlyName.to_string().unwrap_or_default(),
                index: adapter.Anonymous1.Anonymous.IfIndex,
                address: Ipv4Addr::from(address.sin_addr.S_un.S_addr.to_ne_bytes()),
            });
        }
    }
    Ok(found)
}

/// True when Windows Mobile Hotspot is currently active (`192.168.137.1` is up).
pub fn hotspot_active() -> bool {
    adapters().is_ok_and(|all| all.iter().any(|a| a.address == Ipv4Addr::new(192, 168, 137, 1)))
}

/// Looks up a name with the DNS servers of `adapter`, or the usual way without one.
pub fn resolve(host: &str, adapter: Option<&Adapter>) -> io::Result<Vec<Ipv4Addr>> {
    if let Ok(address) = host.parse() {
        return Ok(vec![address]);
    }
    let found = match adapter {
        Some(adapter) => query(host, adapter.index)?,
        None => (host, 0)
            .to_socket_addrs()?
            .filter_map(|a| if let SocketAddr::V4(a) = a { Some(*a.ip()) } else { None })
            .collect(),
    };
    if found.is_empty() { Err(io::Error::other("the name has no IPv4 address")) } else { Ok(found) }
}

fn query(host: &str, interface: u32) -> io::Result<Vec<Ipv4Addr>> {
    let name = HSTRING::from(host);
    let request = DNS_QUERY_REQUEST {
        Version: DNS_QUERY_REQUEST_VERSION1.0,
        QueryName: PCWSTR(name.as_ptr()),
        QueryType: TYPE_A,
        // The cache is shared by all adapters, but internal names can differ per network.
        QueryOptions: DNS_QUERY_BYPASS_CACHE.0 as u64,
        InterfaceIndex: interface,
        ..Default::default()
    };
    let mut result =
        DNS_QUERY_RESULT { Version: DNS_QUERY_RESULTS_VERSION1.0, ..Default::default() };
    let status = unsafe { DnsQueryEx(&request, &mut result, None) };
    let mut found = Vec::new();
    // Declared as the ANSI kind, but this function only exists in a Unicode version.
    let mut next = result.pQueryRecords as *const DNS_RECORDW;
    while let Some(record) = unsafe { next.as_ref() } {
        if record.wType == TYPE_A {
            found.push(Ipv4Addr::from(unsafe { record.Data.A.IpAddress }.to_ne_bytes()));
        }
        next = record.pNext;
    }
    if !result.pQueryRecords.is_null() {
        unsafe { DnsFree(Some(result.pQueryRecords as *const _), DnsFreeRecordList) };
    }
    if status == 0 { Ok(found) } else { Err(io::Error::from_raw_os_error(status)) }
}

/// Connects through `adapter`, or the usual way without one.
///
/// Binding to the address of an adapter is normally enough to choose it. That stops
/// being true when Windows forwards traffic, as it does for a mobile hotspot, so the
/// adapter is also set directly.
pub fn connect(
    to: SocketAddrV4,
    adapter: Option<&Adapter>,
    timeout: Duration,
) -> io::Result<TcpStream> {
    let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
    if let Some(adapter) = adapter {
        socket.bind(&SocketAddrV4::new(adapter.address, 0).into())?;
        send_through(&socket, adapter)?;
    }
    socket.connect_timeout(&to.into(), timeout)?;
    let stream = TcpStream::from(socket);
    keep_alive(&stream)?;
    Ok(stream)
}

/// A UDP socket that sends through `adapter`, or the usual way without one.
pub fn udp(adapter: Option<&Adapter>) -> io::Result<UdpSocket> {
    let address = adapter.map_or(Ipv4Addr::UNSPECIFIED, |adapter| adapter.address);
    let socket = UdpSocket::bind((address, 0))?;
    if let Some(adapter) = adapter {
        send_through(&socket, adapter)?;
    }
    Ok(socket)
}

fn send_through(socket: &impl AsRawSocket, adapter: &Adapter) -> io::Result<()> {
    // For IPv4 this option takes the number in network byte order.
    let index = adapter.index.to_be_bytes();
    let socket = SOCKET(socket.as_raw_socket() as usize);
    match unsafe { setsockopt(socket, IPPROTO_IP.0, IP_UNICAST_IF, Some(&index)) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Notices when the other side disappears without closing the connection.
pub fn keep_alive(stream: &TcpStream) -> io::Result<()> {
    let settings = TcpKeepalive::new().with_time(KEEPALIVE).with_interval(KEEPALIVE / 6);
    socket2::SockRef::from(stream).set_tcp_keepalive(&settings)
}

/// Looks up the hardware MAC address of a LAN or hotspot IPv4 device via Windows ARP.
pub fn mac_of(ip: Ipv4Addr) -> Option<String> {
    if ip.is_loopback() || ip.is_unspecified() {
        return None;
    }
    let dest = u32::from_ne_bytes(ip.octets());
    let mut mac = [0u8; 8];
    let mut len = 6u32;
    let status = unsafe { SendARP(dest, 0, mac.as_mut_ptr().cast(), &mut len) };
    if status != 0 || len == 0 || (len as usize) > mac.len() {
        return None;
    }
    let mut out = String::with_capacity((len as usize) * 3);
    for (i, byte) in mac[..len as usize].iter().enumerate() {
        if i > 0 {
            out.push(':');
        }
        let _ = write!(out, "{byte:02x}");
    }
    Some(out)
}

/// Best-effort reverse lookup (mDNS / NetBIOS / ICS DHCP / PTR) for a LAN IPv4 device name.
pub fn hostname_of(ip: Ipv4Addr) -> Option<String> {
    if ip.is_loopback() || ip.is_unspecified() {
        return None;
    }
    let mut sa = SOCKADDR_IN { sin_family: AF_INET, ..Default::default() };
    sa.sin_addr.S_un.S_addr = u32::from_ne_bytes(ip.octets());
    let mut node = [0u16; 256];
    let status = unsafe {
        GetNameInfoW(
            ptr::from_ref(&sa).cast::<SOCKADDR>(),
            socklen_t(size_of::<SOCKADDR_IN>() as i32),
            Some(&mut node),
            None,
            NI_NAMEREQD_FLAG,
        )
    };
    if status != 0 {
        return None;
    }
    let name = from_wide(&node);
    let trimmed = name.trim().trim_end_matches('.');
    if trimmed.is_empty() || trimmed == ip.to_string() { None } else { Some(trimmed.to_owned()) }
}

/// The program on this PC that opened the connection from `local` to `remote`.
pub fn program_of(local: SocketAddrV4, remote: SocketAddrV4) -> Option<PathBuf> {
    let buffer = fill(ERROR_INSUFFICIENT_BUFFER, |data, size| unsafe {
        GetExtendedTcpTable(
            Some(data.cast()),
            size,
            false,
            AF_INET.0 as u32,
            TCP_TABLE_OWNER_PID_CONNECTIONS,
            0,
        )
    })
    .ok()?;
    let table = buffer.as_ptr() as *const MIB_TCPTABLE_OWNER_PID;
    // The struct declares one row, but the API returns `dwNumEntries` of them.
    let rows = unsafe {
        std::slice::from_raw_parts(
            std::ptr::addr_of!((*table).table) as *const MIB_TCPROW_OWNER_PID,
            (*table).dwNumEntries as usize,
        )
    };
    // Ports are stored in network byte order in the low half of the number.
    let end = |address: u32, port: u32| {
        SocketAddrV4::new(Ipv4Addr::from(address.to_ne_bytes()), u16::from_be(port as u16))
    };
    let row = rows.iter().find(|row| {
        end(row.dwLocalAddr, row.dwLocalPort) == local
            && end(row.dwRemoteAddr, row.dwRemotePort) == remote
    })?;
    process_path(row.dwOwningPid)
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    #[test]
    fn finds_the_program_behind_a_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(server) = listener.local_addr().unwrap() else { panic!() };
        let client = connect(server, None, Duration::from_secs(5)).unwrap();
        let SocketAddr::V4(local) = client.local_addr().unwrap() else { panic!() };
        let found = program_of(local, server).unwrap();
        assert_eq!(found.file_name(), std::env::current_exe().unwrap().file_name());
    }

    #[test]
    fn lists_adapters_and_binds_to_them() {
        let adapters = adapters().unwrap();
        let loopback = adapters.iter().find(|a| a.address.is_loopback()).unwrap();
        assert!(loopback.index > 0 && !loopback.id.contains('{'));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(server) = listener.local_addr().unwrap() else { panic!() };
        let stream = connect(server, Some(loopback), Duration::from_secs(5)).unwrap();
        assert_eq!(stream.local_addr().unwrap().ip(), loopback.address);
    }
}
