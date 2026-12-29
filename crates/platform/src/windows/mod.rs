pub mod apps;
pub mod foreground;
pub mod icons;
pub mod net;
pub mod shell;
pub mod system;
pub mod wifi;

/// Reads a fixed-size, NUL-padded UTF-16 buffer.
fn from_wide(buffer: &[u16]) -> String {
    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..len])
}
