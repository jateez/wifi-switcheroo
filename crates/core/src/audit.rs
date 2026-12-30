//! Size-bounded JSONL audit logging and connected-device fingerprinting for the routing proxy.
//!
//! Logs stay strictly capped on disk using a single rotated backup file (`.1`), so the total
//! disk usage never exceeds the configured limit even under heavy hotspot traffic.
//! Connected-device fingerprints are tracked in a separate compact file so clearing log history
//! does not wipe the list of recently seen devices unless the user explicitly clears devices.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_AUDIT_MAX_MB: u32 = 5;
pub const MIN_AUDIT_MAX_MB: u32 = 1;
pub const MAX_AUDIT_MAX_MB: u32 = 50;

const MAX_UA_CHARS: usize = 80;
const MAX_HOST_CHARS: usize = 253;
const MAX_REASON_CHARS: usize = 120;
const MAX_TRACKED_DEVICES: usize = 64;
const TAIL_SCAN_BYTES: u64 = 64 * 1024;
const LIVE_TAIL_BYTES: u64 = 24 * 1024;

/// Stable fingerprint metadata for a device connecting through the proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceFingerprint {
    /// Deterministic short ID derived from MAC address (preferred) or IP fallback.
    pub id: String,
    pub ip: String,
    pub mac: Option<String>,
    pub hostname: Option<String>,
    pub user_agent: Option<String>,
}

impl DeviceFingerprint {
    pub fn new(
        ip: String,
        mac: Option<String>,
        hostname: Option<String>,
        user_agent: Option<String>,
    ) -> Self {
        let id = Self::compute_id(&ip, mac.as_deref());
        let user_agent = user_agent.as_deref().and_then(sanitize_user_agent);
        Self { id, ip, mac, hostname, user_agent }
    }

    /// Computes a stable `dev-xxxxxxxxxxxx` identifier from MAC (survives DHCP lease changes)
    /// or falls back to the IP address when ARP/MAC is unavailable (e.g. loopback).
    pub fn compute_id(ip: &str, mac: Option<&str>) -> String {
        let key = mac
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(|m| format!("mac:{}", m.to_ascii_lowercase()))
            .unwrap_or_else(|| format!("ip:{}", ip.trim().to_ascii_lowercase()));
        // 64-bit FNV-1a truncated to 48 bits for compact, collision-free LAN device tags.
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in key.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        format!("dev-{:012x}", hash & 0x0000_ffff_ffff_ffff)
    }
}

/// One proxy connection audit record written as a single JSON line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    pub ts: String,
    pub action: &'static str,
    pub proto: &'static str,
    pub host: String,
    pub port: u16,
    pub network: Option<String>,
    pub reason: Option<String>,
    pub device: DeviceFingerprint,
    pub app: Option<String>,
}

impl AuditEntry {
    pub fn now(
        action: &'static str,
        proto: &'static str,
        host: &str,
        port: u16,
        device: DeviceFingerprint,
    ) -> Self {
        Self {
            ts: utc_timestamp(SystemTime::now()),
            action,
            proto,
            host: truncate_clean(host, MAX_HOST_CHARS),
            port,
            network: None,
            reason: None,
            device,
            app: None,
        }
    }

    pub fn with_network(mut self, network: Option<String>) -> Self {
        self.network = network.map(|n| truncate_clean(&n, 80));
        self
    }

    pub fn with_reason(mut self, reason: Option<String>) -> Self {
        self.reason = reason.map(|r| truncate_clean(&r, MAX_REASON_CHARS));
        self
    }

    pub fn with_app(mut self, app: Option<String>) -> Self {
        self.app = app.map(|a| truncate_clean(&a, 64));
        self
    }

    /// Serializes this entry as one compact JSON object without a trailing newline.
    pub fn to_json_line(&self) -> String {
        let mut out = String::with_capacity(220);
        out.push('{');
        push_kv(&mut out, "ts", &self.ts, true);
        push_kv(&mut out, "action", self.action, false);
        push_kv(&mut out, "proto", self.proto, false);
        push_kv(&mut out, "host", &self.host, false);
        let _ = write!(out, ",\"port\":{}", self.port);
        if let Some(network) = &self.network {
            push_kv(&mut out, "net", network, false);
        }
        push_kv(&mut out, "device", &self.device.id, false);
        push_kv(&mut out, "ip", &self.device.ip, false);
        if let Some(mac) = &self.device.mac {
            push_kv(&mut out, "mac", mac, false);
        }
        if let Some(hostname) = &self.device.hostname {
            push_kv(&mut out, "name", hostname, false);
        }
        if let Some(ua) = &self.device.user_agent {
            push_kv(&mut out, "ua", ua, false);
        }
        if let Some(app) = &self.app {
            push_kv(&mut out, "app", app, false);
        }
        if let Some(reason) = &self.reason {
            push_kv(&mut out, "reason", reason, false);
        }
        out.push('}');
        out
    }
}

/// Summary of one recently active device persisted independently of log history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentDevice {
    pub id: String,
    pub ip: String,
    pub mac: Option<String>,
    pub hostname: Option<String>,
    pub requests: usize,
    pub blocked: usize,
    pub last_seen: String,
}

impl RecentDevice {
    fn to_json_line(&self) -> String {
        let mut out = String::with_capacity(160);
        out.push('{');
        push_kv(&mut out, "device", &self.id, true);
        push_kv(&mut out, "ip", &self.ip, false);
        if let Some(mac) = &self.mac {
            push_kv(&mut out, "mac", mac, false);
        }
        if let Some(hostname) = &self.hostname {
            push_kv(&mut out, "name", hostname, false);
        }
        let _ = write!(out, ",\"requests\":{},\"blocked\":{}", self.requests, self.blocked);
        push_kv(&mut out, "ts", &self.last_seen, false);
        out.push('}');
        out
    }

    fn from_json_line(line: &str) -> Option<Self> {
        let id = extract_json_str(line, "device")?;
        let ip = extract_json_str(line, "ip")?;
        let mac = extract_json_str(line, "mac");
        let hostname = extract_json_str(line, "name");
        let requests = extract_json_usize(line, "requests").unwrap_or(1);
        let blocked = extract_json_usize(line, "blocked").unwrap_or(0);
        let last_seen = extract_json_str(line, "ts").unwrap_or_default();
        Some(Self { id, ip, mac, hostname, requests, blocked, last_seen })
    }
}

struct WriterState {
    file_limit: u64,
}

/// Thread-safe rotating JSONL writer that caps total disk usage (active + `.1` backup)
/// and releases the file handle after each write so clearing logs from the Settings window
/// never hits Windows file-sharing locks.
pub struct AuditWriter {
    path: PathBuf,
    inner: Mutex<WriterState>,
}

impl AuditWriter {
    pub fn new(path: PathBuf, max_total_bytes: u64) -> Self {
        let file_limit = split_limit(max_total_bytes);
        Self { path, inner: Mutex::new(WriterState { file_limit }) }
    }

    pub fn set_max_total_bytes(&self, max_total_bytes: u64) {
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        state.file_limit = split_limit(max_total_bytes);
    }

    pub fn record(&self, entry: &AuditEntry) {
        let mut line = entry.to_json_line();
        line.push('\n');
        let bytes = line.as_bytes();
        let state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(parent) = self.path.parent()
            && fs::create_dir_all(parent).is_err()
        {
            return;
        }
        let existing_len = fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        if existing_len > 0 && existing_len.saturating_add(bytes.len() as u64) > state.file_limit {
            let _ = self.rotate();
        }
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = file.write_all(bytes);
        }
        record_device_summary(&self.path, entry);
    }

    fn rotate(&self) -> io::Result<()> {
        let backup = backup_path(&self.path);
        let _ = fs::remove_file(&backup);
        if self.path.exists() {
            fs::rename(&self.path, &backup)?;
        }
        Ok(())
    }
}

fn split_limit(max_total_bytes: u64) -> u64 {
    (max_total_bytes / 2).max(256)
}

/// Path of the single rotated backup file (`proxy-audit.jsonl.1`).
pub fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".1");
    PathBuf::from(name)
}

/// Path of the separate compact connected-device fingerprint registry.
pub fn devices_path(path: &Path) -> PathBuf {
    path.with_file_name("proxy-audit-devices.jsonl")
}

/// Combined size in bytes of the active audit log and its rotated `.1` backup.
pub fn total_log_bytes(path: &Path) -> u64 {
    let active = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let backup = fs::metadata(backup_path(path)).map(|m| m.len()).unwrap_or(0);
    active.saturating_add(backup)
}

/// Removes both the active audit log and its rotated `.1` backup, preserving tracked devices.
pub fn clear_logs(path: &Path) -> io::Result<()> {
    for file in [path.to_path_buf(), backup_path(path)] {
        match fs::remove_file(file) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Removes the separate tracked connected-device fingerprint registry.
pub fn clear_devices(path: &Path) -> io::Result<()> {
    match fs::remove_file(devices_path(path)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Formats a byte count cleanly for UI status labels (`0 B`, `42 KB`, `1.4 MB`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    if bytes >= MB {
        let tenths = (bytes * 10) / MB;
        format!("{}.{} MB", tenths / 10, tenths % 10)
    } else if bytes >= KB {
        format!("{} KB", bytes / KB)
    } else {
        format!("{bytes} B")
    }
}

/// One parsed entry read back from `proxy-audit.jsonl` for the live activity viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRecord {
    pub ts: String,
    pub action: String,
    pub proto: String,
    pub host: String,
    pub port: u16,
    pub network: Option<String>,
    pub device: String,
    pub ip: String,
    pub mac: Option<String>,
    pub hostname: Option<String>,
    pub reason: Option<String>,
}

impl AuditRecord {
    pub fn from_json_line(line: &str) -> Option<Self> {
        let ts = extract_json_str(line, "ts")?;
        let action = extract_json_str(line, "action")?;
        let proto = extract_json_str(line, "proto")?;
        let host = extract_json_str(line, "host")?;
        let port = extract_json_usize(line, "port").unwrap_or(0) as u16;
        let network = extract_json_str(line, "net");
        let device = extract_json_str(line, "device")?;
        let ip = extract_json_str(line, "ip")?;
        let mac = extract_json_str(line, "mac");
        let hostname = extract_json_str(line, "name");
        let reason = extract_json_str(line, "reason");
        Some(Self { ts, action, proto, host, port, network, device, ip, mac, hostname, reason })
    }

    /// Short `HH:MM:SS` clock portion of the UTC timestamp for compact UI display.
    pub fn short_time(&self) -> &str {
        self.ts.split('T').nth(1).and_then(|rest| rest.strip_suffix('Z')).unwrap_or(&self.ts)
    }

    pub fn is_local(&self) -> bool {
        self.ip == "127.0.0.1" || self.ip == "::1"
    }

    pub fn is_issue(&self) -> bool {
        matches!(self.action.as_str(), "block" | "refuse" | "fail")
    }
}

/// Fast change-detection signature `(file_len, modified_nanos)` so the live viewer skips
/// reading disk completely when no new entries were written.
pub fn log_signature(path: &Path) -> (u64, u128) {
    let Ok(meta) = fs::metadata(path) else { return (0, 0) };
    let nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    (meta.len(), nanos)
}

/// Reads at most the last 24 KB of `path` and returns up to `limit` newest audit records first.
pub fn read_recent_entries(path: &Path, limit: usize) -> Vec<AuditRecord> {
    if limit == 0 {
        return Vec::new();
    }
    let Ok(mut file) = File::open(path) else { return Vec::new() };
    let Ok(meta) = file.metadata() else { return Vec::new() };
    let start = meta.len().saturating_sub(LIVE_TAIL_BYTES);
    if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut text = String::new();
    if file.read_to_string(&mut text).is_err() {
        return Vec::new();
    }
    let slice = if start > 0 {
        match text.find('\n') {
            Some(pos) => &text[pos + 1..],
            None => return Vec::new(),
        }
    } else {
        text.as_str()
    };
    slice.lines().rev().filter_map(AuditRecord::from_json_line).take(limit).collect()
}

/// Returns up to `limit` most recently active devices from the persistent device registry,
/// falling back to scanning the tail of the active audit log if no registry exists yet.
pub fn read_recent_devices(path: &Path, limit: usize) -> Vec<RecentDevice> {
    if limit == 0 {
        return Vec::new();
    }
    let reg = devices_path(path);
    if let Ok(text) = fs::read_to_string(&reg) {
        return text.lines().filter_map(RecentDevice::from_json_line).take(limit).collect();
    }
    read_recent_devices_from_log(path, limit)
}

fn record_device_summary(log_path: &Path, entry: &AuditEntry) {
    let reg = devices_path(log_path);
    let mut devices = fs::read_to_string(&reg)
        .map(|t| t.lines().filter_map(RecentDevice::from_json_line).collect::<Vec<_>>())
        .unwrap_or_default();
    let is_blocked = entry.action == "block";
    if let Some(pos) = devices.iter().position(|d| d.id == entry.device.id) {
        let mut dev = devices.remove(pos);
        dev.ip = entry.device.ip.clone();
        if entry.device.mac.is_some() {
            dev.mac = entry.device.mac.clone();
        }
        if entry.device.hostname.is_some() {
            dev.hostname = entry.device.hostname.clone();
        }
        dev.requests = dev.requests.saturating_add(1);
        if is_blocked {
            dev.blocked = dev.blocked.saturating_add(1);
        }
        dev.last_seen = entry.ts.clone();
        devices.insert(0, dev);
    } else {
        devices.insert(
            0,
            RecentDevice {
                id: entry.device.id.clone(),
                ip: entry.device.ip.clone(),
                mac: entry.device.mac.clone(),
                hostname: entry.device.hostname.clone(),
                requests: 1,
                blocked: usize::from(is_blocked),
                last_seen: entry.ts.clone(),
            },
        );
        devices.truncate(MAX_TRACKED_DEVICES);
    }
    let mut out = String::with_capacity(devices.len() * 140);
    for dev in &devices {
        out.push_str(&dev.to_json_line());
        out.push('\n');
    }
    let tmp = reg.with_extension("jsonl.tmp");
    if fs::write(&tmp, out).is_ok() {
        let _ = fs::rename(&tmp, &reg);
    }
}

fn read_recent_devices_from_log(path: &Path, limit: usize) -> Vec<RecentDevice> {
    let Ok(mut file) = File::open(path) else { return Vec::new() };
    let Ok(meta) = file.metadata() else { return Vec::new() };
    let len = meta.len();
    let start = len.saturating_sub(TAIL_SCAN_BYTES);
    if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut text = String::new();
    if file.read_to_string(&mut text).is_err() {
        return Vec::new();
    }
    let lines = text.lines().skip(usize::from(start > 0));
    let mut by_id: HashMap<String, RecentDevice> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for line in lines {
        let Some(id) = extract_json_str(line, "device") else { continue };
        let Some(ip) = extract_json_str(line, "ip") else { continue };
        let mac = extract_json_str(line, "mac");
        let hostname = extract_json_str(line, "name");
        let ts = extract_json_str(line, "ts").unwrap_or_default();
        let is_blocked = extract_json_str(line, "action").as_deref() == Some("block");
        if let Some(existing) = by_id.get_mut(&id) {
            existing.ip = ip;
            if mac.is_some() {
                existing.mac = mac;
            }
            if hostname.is_some() {
                existing.hostname = hostname;
            }
            existing.requests += 1;
            if is_blocked {
                existing.blocked += 1;
            }
            existing.last_seen = ts;
            if let Some(pos) = order.iter().position(|other| other == &id) {
                order.remove(pos);
            }
            order.push(id);
        } else {
            by_id.insert(
                id.clone(),
                RecentDevice {
                    id: id.clone(),
                    ip,
                    mac,
                    hostname,
                    requests: 1,
                    blocked: usize::from(is_blocked),
                    last_seen: ts,
                },
            );
            order.push(id);
        }
    }
    order.into_iter().rev().take(limit).filter_map(|id| by_id.remove(&id)).collect()
}

/// Cleans and caps a User-Agent header value so logs stay compact and single-line.
pub fn sanitize_user_agent(raw: &str) -> Option<String> {
    let cleaned = truncate_clean(raw, MAX_UA_CHARS);
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Formats `now` as UTC RFC 3339 (`YYYY-MM-DDTHH:MM:SSZ`) without external crates.
pub fn utc_timestamp(now: SystemTime) -> String {
    let secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    // Civil calendar conversion from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

fn truncate_clean(raw: &str, max_chars: usize) -> String {
    raw.trim().chars().filter(|c| !c.is_control()).take(max_chars).collect()
}

fn push_kv(out: &mut String, key: &str, value: &str, first: bool) {
    if !first {
        out.push(',');
    }
    out.push('"');
    out.push_str(key);
    out.push_str("\":\"");
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn extract_json_str(line: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":\"");
    let start = line.find(&needle)? + needle.len();
    let mut out = String::new();
    let mut chars = line[start..].chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

fn extract_json_usize(line: &str, key: &str) -> Option<usize> {
    let needle = format!("\"{key}\":");
    let start = line.find(&needle)? + needle.len();
    let digits: String = line[start..].chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn formats_utc_timestamps_accurately() {
        assert_eq!(utc_timestamp(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        // 2024-02-29T12:34:56Z (leap day)
        let leap = UNIX_EPOCH + Duration::from_secs(1_709_210_096);
        assert_eq!(utc_timestamp(leap), "2024-02-29T12:34:56Z");
    }

    #[test]
    fn fingerprint_prefers_mac_over_ip_and_is_case_insensitive() {
        let a = DeviceFingerprint::compute_id("192.168.137.42", Some("AA:BB:CC:DD:EE:FF"));
        let b = DeviceFingerprint::compute_id("192.168.137.99", Some("aa:bb:cc:dd:ee:ff"));
        let c = DeviceFingerprint::compute_id("192.168.137.42", None);
        assert!(a.starts_with("dev-"));
        assert_eq!(a.len(), 16);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn rotates_caps_disk_and_preserves_devices_when_clearing_log() {
        let dir = std::env::temp_dir().join(format!("switcheroo-audit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("proxy-audit.jsonl");

        // Cap total budget to 2 KB (1 KB active + 1 KB backup).
        let writer = AuditWriter::new(path.clone(), 2048);
        let dev1 = DeviceFingerprint::new(
            "192.168.137.21".into(),
            Some("aa:bb:cc:dd:ee:01".into()),
            Some("phone-a".into()),
            Some("Mozilla/5.0 \"quoted\" test".into()),
        );
        let dev2 = DeviceFingerprint::new(
            "192.168.137.22".into(),
            Some("aa:bb:cc:dd:ee:02".into()),
            None,
            None,
        );
        for i in 0..30 {
            let entry = AuditEntry::now(
                if i % 7 == 0 { "block" } else { "allow" },
                "CONNECT",
                &format!("site-{i}.example.com"),
                443,
                if i % 2 == 0 { dev1.clone() } else { dev2.clone() },
            )
            .with_network(Some("Office-WiFi".into()))
            .with_reason((i % 7 == 0).then(|| "blocked by *.restricted.example".into()));
            writer.record(&entry);
        }

        let total = total_log_bytes(&path);
        assert!(total > 0);
        assert!(total <= 2048, "expected bounded audit log <= 2048 bytes, got {total}");
        assert!(backup_path(&path).exists(), "expected rotated .1 backup file");

        let entries = read_recent_entries(&path, 5);
        assert!(!entries.is_empty());
        assert_eq!(entries[0].host, "site-29.example.com");
        assert!(log_signature(&path).0 > 0);

        // Clearing log history keeps the recent connected device registry intact.
        clear_logs(&path).unwrap();
        assert_eq!(total_log_bytes(&path), 0);
        let recent = read_recent_devices(&path, 5);
        assert_eq!(recent.len(), 2);
        assert!(recent.iter().any(|d| d.mac.as_deref() == Some("aa:bb:cc:dd:ee:01")));

        // Explicitly clearing devices removes the registry too.
        clear_devices(&path).unwrap();
        assert!(read_recent_devices(&path, 5).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn formats_byte_sizes() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(42 * 1024), "42 KB");
        assert_eq!(format_bytes(1_572_864), "1.5 MB");
    }
}
