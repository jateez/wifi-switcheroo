//! Extracts native macOS app icons as 32x32 straight-alpha BGRA images for GPUI.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr;

use objc2::msg_send;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::NSString;

const ICON_SIZE: usize = 32;

/// Extracted app icon in straight-alpha BGRA byte order (matches GPUI's `RenderImage`).
#[derive(Debug, Clone)]
pub struct AppIcon {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CgPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CgSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CgRect {
    origin: CgPoint,
    size: CgSize,
}

const K_CG_IMAGE_ALPHA_PREMULTIPLIED_FIRST: u32 = 2;
const K_CG_BITMAP_BYTE_ORDER_32_LITTLE: u32 = 2 << 12;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    fn CGColorSpaceRelease(space: *mut c_void);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: *mut c_void,
        bitmap_info: u32,
    ) -> *mut c_void;
    fn CGContextDrawImage(ctx: *mut c_void, rect: CgRect, image: *mut c_void);
    fn CGContextRelease(ctx: *mut c_void);
}

pub fn app_icon(path: &Path) -> Option<AppIcon> {
    if !path.exists() {
        return None;
    }
    let workspace = NSWorkspace::sharedWorkspace();
    let ns_path = NSString::from_str(&path.to_string_lossy());
    let image = workspace.iconForFile(&ns_path);
    let cg_image: *mut c_void = unsafe {
        msg_send![
            &*image,
            CGImageForProposedRect: ptr::null_mut::<c_void>(),
            context: ptr::null::<c_void>(),
            hints: ptr::null::<c_void>()
        ]
    };
    if cg_image.is_null() {
        return None;
    }
    render_cg_image_bgra(cg_image, ICON_SIZE)
}

pub fn app_icons(paths: &[PathBuf]) -> Vec<(PathBuf, Option<AppIcon>)> {
    paths.iter().map(|path| (path.clone(), app_icon(path))).collect()
}

fn render_cg_image_bgra(cg_image: *mut c_void, size: usize) -> Option<AppIcon> {
    let mut bgra = vec![0u8; size * size * 4];
    unsafe {
        let space = CGColorSpaceCreateDeviceRGB();
        if space.is_null() {
            return None;
        }
        let bitmap_info = K_CG_IMAGE_ALPHA_PREMULTIPLIED_FIRST | K_CG_BITMAP_BYTE_ORDER_32_LITTLE;
        let ctx = CGBitmapContextCreate(
            bgra.as_mut_ptr().cast(),
            size,
            size,
            8,
            size * 4,
            space,
            bitmap_info,
        );
        CGColorSpaceRelease(space);
        if ctx.is_null() {
            return None;
        }
        let rect = CgRect {
            origin: CgPoint { x: 0.0, y: 0.0 },
            size: CgSize { width: size as f64, height: size as f64 },
        };
        CGContextDrawImage(ctx, rect, cg_image);
        CGContextRelease(ctx);
    }
    unpremultiply_bgra(&mut bgra);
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
