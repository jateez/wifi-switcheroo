//! Extracts native Windows icons for `.exe` apps as straight-alpha BGRA images.

use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::ptr;
use std::slice;

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GdiFlush, HBITMAP, HDC, HGDIOBJ, SelectObject,
};
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
use windows::Win32::UI::WindowsAndMessaging::{DI_MASK, DI_NORMAL, DestroyIcon, DrawIconEx, HICON};
use windows::core::HSTRING;

const ICON_SIZE: i32 = 32;

/// Extracted app icon in straight-alpha BGRA byte order (matches GPUI's `RenderImage`).
#[derive(Debug, Clone)]
pub struct AppIcon {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Extracts the shell icon for a single executable path.
pub fn app_icon(path: &Path) -> Option<AppIcon> {
    let _com = ComApartment::init();
    extract_one(path)
}

/// Extracts shell icons for a batch of executable paths, initializing COM once.
pub fn app_icons(paths: &[PathBuf]) -> Vec<(PathBuf, Option<AppIcon>)> {
    let _com = ComApartment::init();
    paths.iter().map(|path| (path.clone(), extract_one(path))).collect()
}

fn extract_one(path: &Path) -> Option<AppIcon> {
    if !path.is_file() {
        return None;
    }
    let wide = HSTRING::from(path);
    let mut shfi = SHFILEINFOW::default();
    let ok = unsafe {
        SHGetFileInfoW(
            &wide,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut shfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if ok == 0 || shfi.hIcon.is_invalid() {
        return None;
    }
    let icon = IconGuard(shfi.hIcon);
    hicon_to_bgra(icon.0, ICON_SIZE)
}

fn hicon_to_bgra(hicon: HICON, size: i32) -> Option<AppIcon> {
    if size <= 0 {
        return None;
    }
    let dc = DcGuard(unsafe { CreateCompatibleDC(None) });
    if dc.0.is_invalid() {
        return None;
    }

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits: *mut c_void = ptr::null_mut();
    let bitmap = BitmapGuard(
        unsafe { CreateDIBSection(Some(dc.0), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) }.ok()?,
    );
    if bits.is_null() {
        return None;
    }
    let _selected = SelectedObject::select(dc.0, bitmap.0.into());

    let byte_len = (size as usize) * (size as usize) * 4;
    let dib_slice = unsafe { slice::from_raw_parts_mut(bits.cast::<u8>(), byte_len) };
    dib_slice.fill(0);

    unsafe {
        DrawIconEx(dc.0, 0, 0, hicon, size, size, 0, None, DI_NORMAL).ok()?;
        let _ = GdiFlush();
    }

    let mut bgra = dib_slice.to_vec();
    if bgra.as_chunks::<4>().0.iter().any(|p| p[3] != 0) {
        // Modern 32-bit ARGB icon blended onto a black DIB: un-premultiply into straight BGRA.
        unpremultiply_bgra(&mut bgra);
    } else {
        // Legacy 24-bit + mask icon: recover opacity from the AND-mask over white.
        dib_slice.fill(0xFF);
        unsafe {
            DrawIconEx(dc.0, 0, 0, hicon, size, size, 0, None, DI_MASK).ok()?;
            let _ = GdiFlush();
        }
        apply_and_mask(&mut bgra, dib_slice);
    }

    if bgra.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
        return None;
    }

    Some(AppIcon { width: size as u32, height: size as u32, bgra })
}

fn unpremultiply_bgra(bgra: &mut [u8]) {
    for p in bgra.as_chunks_mut::<4>().0 {
        let a = p[3];
        if a > 0 && a < 255 {
            let inv = 255.0 / f32::from(a);
            p[0] = (f32::from(p[0]) * inv).round().min(255.0) as u8;
            p[1] = (f32::from(p[1]) * inv).round().min(255.0) as u8;
            p[2] = (f32::from(p[2]) * inv).round().min(255.0) as u8;
        }
    }
}

fn apply_and_mask(bgra: &mut [u8], mask: &[u8]) {
    for (dst, m) in bgra.as_chunks_mut::<4>().0.iter_mut().zip(mask.as_chunks::<4>().0) {
        if m[0] == 0 {
            dst[3] = 255;
        } else {
            *dst = [0, 0, 0, 0];
        }
    }
}

struct ComApartment(bool);

impl ComApartment {
    fn init() -> Self {
        let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        Self(initialized)
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct IconGuard(HICON);

impl Drop for IconGuard {
    fn drop(&mut self) {
        let _ = unsafe { DestroyIcon(self.0) };
    }
}

struct DcGuard(HDC);

impl Drop for DcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { DeleteDC(self.0) };
        }
    }
}

struct BitmapGuard(HBITMAP);

impl Drop for BitmapGuard {
    fn drop(&mut self) {
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}

struct SelectedObject {
    dc: HDC,
    previous: HGDIOBJ,
}

impl SelectedObject {
    fn select(dc: HDC, next: HGDIOBJ) -> Self {
        let previous = unsafe { SelectObject(dc, next) };
        Self { dc, previous }
    }
}

impl Drop for SelectedObject {
    fn drop(&mut self) {
        if !self.previous.is_invalid() {
            let _ = unsafe { SelectObject(self.dc, self.previous) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpremultiply_restores_straight_channels() {
        let mut px = vec![64, 128, 32, 128, 10, 20, 30, 255, 0, 0, 0, 0];
        unpremultiply_bgra(&mut px);
        assert_eq!(&px[0..4], &[128, 255, 64, 128]);
        assert_eq!(&px[4..8], &[10, 20, 30, 255]);
        assert_eq!(&px[8..12], &[0, 0, 0, 0]);
    }

    #[test]
    fn and_mask_keeps_opaque_and_clears_transparent_pixels() {
        let mut bgra = vec![10, 20, 30, 0, 40, 50, 60, 0];
        let mask = vec![0, 0, 0, 0, 255, 255, 255, 0];
        apply_and_mask(&mut bgra, &mask);
        assert_eq!(bgra, vec![10, 20, 30, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn extracts_system_exe_icon() {
        let notepad = Path::new(r"C:\Windows\System32\notepad.exe");
        if notepad.is_file() {
            let icon = app_icon(notepad).expect("notepad.exe should have an icon");
            assert_eq!(icon.width, 32);
            assert_eq!(icon.height, 32);
            assert_eq!(icon.bgra.len(), 32 * 32 * 4);
            assert!(icon.bgra.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
        }
    }
}
