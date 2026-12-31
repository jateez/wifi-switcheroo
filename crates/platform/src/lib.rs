//! Everything that talks to the operating system.
//!
//! The types here are shared by all platforms. Each platform module provides
//! `apps`, `foreground`, `shell`, `system` and `wifi` with the same functions.

use std::fmt;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use crate::windows::{apps, foreground, icons, net, shell, system, wifi};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use crate::macos::{apps, foreground, icons, net, shell, system, wifi};

/// The Wi-Fi network the device is connected to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    /// Name of the saved profile. Usually, but not always, the same as the SSID.
    pub profile: String,
    pub ssid: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WifiError {
    /// The OS hides Wi-Fi details until the user allows location access.
    LocationDenied,
    /// There is no Wi-Fi adapter, or it is turned off at the hardware level.
    NoAdapter,
    /// Any other OS error code.
    Os(u32),
}

impl fmt::Display for WifiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LocationDenied => {
                #[cfg(target_os = "macos")]
                {
                    f.write_str(
                        "macOS is hiding Wi-Fi names: allow Location Services for Wi-Fi Switcheroo",
                    )
                }
                #[cfg(not(target_os = "macos"))]
                {
                    f.write_str("Windows is blocking Wi-Fi details: location access is off")
                }
            }
            Self::NoAdapter => f.write_str("no Wi-Fi adapter found"),
            Self::Os(code) => write!(f, "Wi-Fi error {code}"),
        }
    }
}

impl std::error::Error for WifiError {}
