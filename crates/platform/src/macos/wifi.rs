//! Wi-Fi management on macOS via `networksetup` and `ipconfig`.

use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use super::net::hardware_port_names;
use super::shell::{Input, Shell};
use crate::{Connection, WifiError};

const WATCH_INTERVAL: Duration = Duration::from_secs(2);

/// One detected Wi-Fi adapter and its current connection, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterInfo {
    /// BSD interface name such as `en0`, matching `net::Adapter::id`.
    pub id: String,
    /// Hardware port description from macOS, such as `Wi-Fi`.
    pub description: String,
    pub connection: Option<Connection>,
}

pub struct Wifi {
    watching: Arc<AtomicBool>,
}

impl Wifi {
    pub fn open() -> Result<Self, WifiError> {
        Ok(Self { watching: Arc::new(AtomicBool::new(false)) })
    }

    fn wifi_devices(&self) -> Result<Vec<(String, String)>, WifiError> {
        let mut devices: Vec<(String, String)> = hardware_port_names()
            .into_iter()
            .filter(|(_, port)| {
                let lower = port.to_ascii_lowercase();
                lower.contains("wi-fi") || lower.contains("airport") || lower.contains("wlan")
            })
            .collect();
        devices.sort_by(|a, b| a.0.cmp(&b.0));
        if devices.is_empty() {
            return Err(WifiError::NoAdapter);
        }
        Ok(devices)
    }

    fn primary_device(&self) -> Result<String, WifiError> {
        let devices = self.wifi_devices()?;
        for (dev, _) in &devices {
            if matches!(connection_for(dev), Ok(Some(_))) {
                return Ok(dev.clone());
            }
        }
        devices.into_iter().next().map(|(dev, _)| dev).ok_or(WifiError::NoAdapter)
    }

    pub fn current(&self) -> Result<Option<Connection>, WifiError> {
        let dev = self.primary_device()?;
        connection_for(&dev)
    }

    pub fn links(&self) -> Result<Vec<(String, Option<Connection>)>, WifiError> {
        let devices = self.wifi_devices()?;
        devices
            .into_iter()
            .map(|(dev, _)| {
                let conn = connection_for(&dev)?;
                Ok((dev, conn))
            })
            .collect()
    }

    pub fn adapter_info(&self) -> Result<Vec<AdapterInfo>, WifiError> {
        let devices = self.wifi_devices()?;
        devices
            .into_iter()
            .map(|(id, description)| {
                let connection = connection_for(&id)?;
                Ok(AdapterInfo { id, description, connection })
            })
            .collect()
    }

    pub fn profiles(&self) -> Result<Vec<String>, WifiError> {
        let dev = self.primary_device()?;
        profiles_for(&dev)
    }

    /// Polls macOS Wi-Fi state in the background and posts `Input::NetworkChanged` on changes.
    pub fn watch(&self, shell: Shell) -> Result<(), WifiError> {
        if self.watching.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let flag = Arc::clone(&self.watching);
        let _ = thread::Builder::new().name("wifi-watch".into()).spawn(move || {
            let mut last = snapshot_links();
            while flag.load(Ordering::SeqCst) {
                thread::sleep(WATCH_INTERVAL);
                if !flag.load(Ordering::SeqCst) {
                    break;
                }
                let next = snapshot_links();
                if next != last {
                    last = next;
                    shell.post(Input::NetworkChanged);
                }
            }
        });
        Ok(())
    }

    pub fn scan(&self) -> Result<(), WifiError> {
        let _ = self.primary_device()?;
        Ok(())
    }

    pub fn scan_on(&self, id: &str) -> Result<(), WifiError> {
        let devices = self.wifi_devices()?;
        if !devices.iter().any(|(dev, _)| dev == id) {
            return Err(WifiError::NoAdapter);
        }
        Ok(())
    }

    pub fn in_range(&self) -> Result<Vec<String>, WifiError> {
        let dev = self.primary_device()?;
        in_range_for(&dev)
    }

    pub fn in_range_on(&self, id: &str) -> Result<Vec<String>, WifiError> {
        in_range_for(id)
    }

    pub fn connect(&self, profile: &str) -> Result<(), WifiError> {
        let dev = self.primary_device()?;
        connect_device(&dev, profile)
    }

    pub fn connect_on(&self, id: &str, profile: &str) -> Result<(), WifiError> {
        connect_device(id, profile)
    }
}

impl Drop for Wifi {
    fn drop(&mut self) {
        self.watching.store(false, Ordering::SeqCst);
    }
}

fn snapshot_links() -> Vec<(String, Option<String>)> {
    let mut devices: Vec<String> = hardware_port_names()
        .into_iter()
        .filter(|(_, port)| {
            let lower = port.to_ascii_lowercase();
            lower.contains("wi-fi") || lower.contains("airport") || lower.contains("wlan")
        })
        .map(|(dev, _)| dev)
        .collect();
    devices.sort();
    devices
        .into_iter()
        .map(|dev| {
            let ssid = connection_for(&dev).ok().flatten().map(|c| c.ssid);
            (dev, ssid)
        })
        .collect()
}

fn connection_for(device: &str) -> Result<Option<Connection>, WifiError> {
    if let Ok(output) = Command::new("networksetup").args(["-getairportnetwork", device]).output() {
        let text = String::from_utf8_lossy(&output.stdout);
        let trimmed = text.trim();
        if trimmed.contains("You are not associated") {
            return Ok(None);
        }
        if let Some(ssid) = trimmed.strip_prefix("Current Wi-Fi Network:") {
            let ssid = ssid.trim();
            if !ssid.is_empty() && !is_redacted(ssid) {
                return Ok(Some(Connection { profile: ssid.to_owned(), ssid: ssid.to_owned() }));
            }
        }
    }

    // Fallback for newer macOS releases: inspect `ipconfig getsummary <device>`.
    if let Ok(output) = Command::new("ipconfig").args(["getsummary", device]).output() {
        let text = String::from_utf8_lossy(&output.stdout);
        let mut ssid_val: Option<&str> = None;
        let mut associated = false;
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(val) = trimmed.strip_prefix("SSID :") {
                ssid_val = Some(val.trim());
            } else if trimmed.starts_with("BSSID :") && !trimmed.ends_with("0:0:0:0:0:0") {
                associated = true;
            }
        }
        if let Some(ssid) = ssid_val {
            if is_redacted(ssid) {
                return Err(WifiError::LocationDenied);
            }
            if !ssid.is_empty() {
                return Ok(Some(Connection { profile: ssid.to_owned(), ssid: ssid.to_owned() }));
            }
        }
        if associated {
            return Err(WifiError::LocationDenied);
        }
    }

    Ok(None)
}

fn is_redacted(ssid: &str) -> bool {
    let lower = ssid.to_ascii_lowercase();
    lower == "<redacted>" || lower == "redacted"
}

fn profiles_for(device: &str) -> Result<Vec<String>, WifiError> {
    let output = Command::new("networksetup")
        .args(["-listpreferredwirelessnetworks", device])
        .output()
        .map_err(|_| WifiError::NoAdapter)?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut names = Vec::new();
    for line in text.lines().skip(1) {
        let name = line.trim();
        if !name.is_empty() && !names.iter().any(|existing| existing == name) {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

fn in_range_for(device: &str) -> Result<Vec<String>, WifiError> {
    let mut names = profiles_for(device)?;
    if let Ok(Some(curr)) = connection_for(device)
        && !names.iter().any(|n| n == &curr.profile)
    {
        names.insert(0, curr.profile);
    }
    names.sort();
    names.dedup();
    Ok(names)
}

fn connect_device(device: &str, profile: &str) -> Result<(), WifiError> {
    let output = Command::new("networksetup")
        .args(["-setairportnetwork", device, profile])
        .output()
        .map_err(|_| WifiError::NoAdapter)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(WifiError::Os(output.status.code().unwrap_or(1) as u32))
    }
}
