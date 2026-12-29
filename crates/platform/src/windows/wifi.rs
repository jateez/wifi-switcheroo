//! Wi-Fi through the Windows Native Wifi API.

use std::ffi::c_void;
use std::ptr;

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::NetworkManagement::WiFi::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{GUID, HSTRING, PCWSTR};

use super::from_wide;
use super::shell::{MSG_NETWORK, Shell};
use crate::{Connection, WifiError};

const ERROR_SUCCESS: u32 = 0;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_NOT_FOUND: u32 = 1168;
const ERROR_INVALID_STATE: u32 = 5023;

fn check(code: u32) -> Result<(), WifiError> {
    match code {
        ERROR_SUCCESS => Ok(()),
        ERROR_ACCESS_DENIED => Err(WifiError::LocationDenied),
        other => Err(WifiError::Os(other)),
    }
}

/// One detected Wi-Fi adapter and its current connection, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterInfo {
    /// Uppercase GUID without braces, matching `net::Adapter::id`.
    pub id: String,
    /// Hardware description from Windows, such as `Realtek RTL8188EU...`.
    pub description: String,
    pub connection: Option<Connection>,
}

/// Memory handed out by the WLAN API, freed on drop.
struct WlanMemory<T>(*mut T);

impl<T> Drop for WlanMemory<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WlanFreeMemory(self.0 as *const c_void) };
        }
    }
}

pub struct Wifi {
    handle: HANDLE,
}

impl Wifi {
    pub fn open() -> Result<Self, WifiError> {
        let mut version = 0;
        let mut handle = HANDLE::default();
        check(unsafe { WlanOpenHandle(WLAN_API_VERSION_2_0, None, &mut version, &mut handle) })?;
        Ok(Self { handle })
    }

    /// Looked up on every call, because adapters can be plugged in or removed.
    fn adapters(&self) -> Result<Vec<WLAN_INTERFACE_INFO>, WifiError> {
        let mut raw = ptr::null_mut();
        check(unsafe { WlanEnumInterfaces(self.handle, None, &mut raw) })?;
        let list = WlanMemory(raw);
        // The struct declares one item, but the API returns `dwNumberOfItems` of them.
        let adapters = unsafe {
            std::slice::from_raw_parts(
                ptr::addr_of!((*list.0).InterfaceInfo) as *const WLAN_INTERFACE_INFO,
                (*list.0).dwNumberOfItems as usize,
            )
        };
        Ok(adapters.to_vec())
    }

    /// The adapter that foreground switching works with.
    fn adapter(&self) -> Result<GUID, WifiError> {
        let adapters = self.adapters()?;
        adapters
            .iter()
            .find(|a| a.isState == wlan_interface_state_connected)
            .or_else(|| adapters.first())
            .map(|a| a.InterfaceGuid)
            .ok_or(WifiError::NoAdapter)
    }

    /// The current network, or `None` when not connected.
    pub fn current(&self) -> Result<Option<Connection>, WifiError> {
        self.connection(&self.adapter()?)
    }

    /// Every Wi-Fi adapter, by the same id as `net::Adapter`, and what it is connected to.
    pub fn links(&self) -> Result<Vec<(String, Option<Connection>)>, WifiError> {
        self.adapters()?
            .iter()
            .map(|a| Ok((format!("{:?}", a.InterfaceGuid), self.connection(&a.InterfaceGuid)?)))
            .collect()
    }

    /// Every detected Wi-Fi adapter with its description and current connection.
    pub fn adapter_info(&self) -> Result<Vec<AdapterInfo>, WifiError> {
        self.adapters()?
            .iter()
            .map(|a| {
                Ok(AdapterInfo {
                    id: format!("{:?}", a.InterfaceGuid),
                    description: from_wide(&a.strInterfaceDescription),
                    connection: self.connection(&a.InterfaceGuid)?,
                })
            })
            .collect()
    }

    /// Turns an id from `links` back into an adapter.
    fn by_id(&self, id: &str) -> Result<GUID, WifiError> {
        self.adapters()?
            .iter()
            .map(|a| a.InterfaceGuid)
            .find(|guid| format!("{guid:?}") == id)
            .ok_or(WifiError::NoAdapter)
    }

    fn connection(&self, adapter: &GUID) -> Result<Option<Connection>, WifiError> {
        let mut size = 0;
        let mut raw = ptr::null_mut();
        let code = unsafe {
            WlanQueryInterface(
                self.handle,
                adapter,
                wlan_intf_opcode_current_connection,
                None,
                &mut size,
                &mut raw,
                None,
            )
        };
        if code == ERROR_INVALID_STATE || code == ERROR_NOT_FOUND {
            return Ok(None);
        }
        check(code)?;
        let memory = WlanMemory(raw as *mut WLAN_CONNECTION_ATTRIBUTES);
        let info = unsafe { &*memory.0 };
        if info.isState != wlan_interface_state_connected {
            return Ok(None);
        }
        let ssid = &info.wlanAssociationAttributes.dot11Ssid;
        let len = (ssid.uSSIDLength as usize).min(ssid.ucSSID.len());
        Ok(Some(Connection {
            profile: from_wide(&info.strProfileName),
            ssid: String::from_utf8_lossy(&ssid.ucSSID[..len]).into_owned(),
        }))
    }

    /// Names of the Wi-Fi networks saved in Windows.
    pub fn profiles(&self) -> Result<Vec<String>, WifiError> {
        let adapter = self.adapter()?;
        let mut raw = ptr::null_mut();
        check(unsafe { WlanGetProfileList(self.handle, &adapter, None, &mut raw) })?;
        let list = WlanMemory(raw);
        let profiles = unsafe {
            std::slice::from_raw_parts(
                ptr::addr_of!((*list.0).ProfileInfo) as *const WLAN_PROFILE_INFO,
                (*list.0).dwNumberOfItems as usize,
            )
        };
        Ok(profiles.iter().map(|p| from_wide(&p.strProfileName)).collect())
    }

    /// Sends `Input::NetworkChanged` on connects, disconnects and finished scans.
    pub fn watch(&self, shell: Shell) -> Result<(), WifiError> {
        check(unsafe {
            WlanRegisterNotification(
                self.handle,
                WLAN_NOTIFICATION_SOURCE_ACM,
                true,
                Some(network_event),
                Some(shell.window.0),
                None,
                None,
            )
        })
    }

    /// Starts looking for networks. Takes a few seconds in the background.
    pub fn scan(&self) -> Result<(), WifiError> {
        self.start_scan(&self.adapter()?)
    }

    pub fn scan_on(&self, id: &str) -> Result<(), WifiError> {
        self.start_scan(&self.by_id(id)?)
    }

    fn start_scan(&self, adapter: &GUID) -> Result<(), WifiError> {
        check(unsafe { WlanScan(self.handle, adapter, None, None, None) })
    }

    /// Names of the saved networks that are in range, as of the last scan.
    /// Hidden networks do not announce themselves, so those are always included.
    pub fn in_range(&self) -> Result<Vec<String>, WifiError> {
        self.available(&self.adapter()?)
    }

    pub fn in_range_on(&self, id: &str) -> Result<Vec<String>, WifiError> {
        self.available(&self.by_id(id)?)
    }

    fn available(&self, adapter: &GUID) -> Result<Vec<String>, WifiError> {
        let mut raw = ptr::null_mut();
        check(unsafe {
            WlanGetAvailableNetworkList(
                self.handle,
                adapter,
                WLAN_AVAILABLE_NETWORK_INCLUDE_ALL_MANUAL_HIDDEN_PROFILES,
                None,
                &mut raw,
            )
        })?;
        let list = WlanMemory(raw);
        let networks = unsafe {
            std::slice::from_raw_parts(
                ptr::addr_of!((*list.0).Network) as *const WLAN_AVAILABLE_NETWORK,
                (*list.0).dwNumberOfItems as usize,
            )
        };
        let mut names: Vec<String> = networks
            .iter()
            .filter(|n| n.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0)
            .map(|n| from_wide(&n.strProfileName))
            .collect();
        names.sort();
        names.dedup();
        Ok(names)
    }

    /// Starts connecting to a saved network. Returns before the connection is up.
    pub fn connect(&self, profile: &str) -> Result<(), WifiError> {
        self.start_connecting(&self.adapter()?, profile)
    }

    pub fn connect_on(&self, id: &str, profile: &str) -> Result<(), WifiError> {
        self.start_connecting(&self.by_id(id)?, profile)
    }

    fn start_connecting(&self, adapter: &GUID, profile: &str) -> Result<(), WifiError> {
        let name = HSTRING::from(profile);
        let parameters = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: PCWSTR(name.as_ptr()),
            pDot11Ssid: ptr::null_mut(),
            pDesiredBssidList: ptr::null_mut(),
            dot11BssType: dot11_BSS_type_any,
            dwFlags: 0,
        };
        check(unsafe { WlanConnect(self.handle, adapter, &parameters, None) })
    }
}

/// Called by Windows on a thread of its own, so it only passes the news on.
unsafe extern "system" fn network_event(event: *mut L2_NOTIFICATION_DATA, window: *mut c_void) {
    if event.is_null() {
        return;
    }
    const RELEVANT: [WLAN_NOTIFICATION_ACM; 5] = [
        wlan_notification_acm_connection_complete,
        wlan_notification_acm_connection_attempt_fail,
        wlan_notification_acm_disconnected,
        wlan_notification_acm_scan_complete,
        wlan_notification_acm_scan_fail,
    ];
    let code = unsafe { (*event).NotificationCode } as i32;
    if RELEVANT.iter().any(|relevant| relevant.0 == code) {
        let _ = unsafe { PostMessageW(Some(HWND(window)), MSG_NETWORK, WPARAM(0), LPARAM(0)) };
    }
}

impl Drop for Wifi {
    fn drop(&mut self) {
        unsafe { WlanCloseHandle(self.handle, None) };
    }
}
