//! Use Cua Driver's HWND-bound Windows.Graphics.Capture backend even
//! when another app covers the window. Only a primary-display request
//! may read pixels from the display device context.
//! Adapted from Cua Driver d7c182f4 (MIT, Copyright (c) 2026 Cua AI, Inc.):
//! platform-windows/src/wgc.rs.

use std::ffi::c_void;
use std::mem::size_of;

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, HBITMAP, HDC, HGDIOBJ, ReleaseDC,
    SRCCOPY, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

use crate::error::{CuaError, CuaResult};
use crate::types::{Screenshot, WindowInfo};

use super::NAME;

/// One memory bitmap with the device contexts it needs. Dropping the canvas
/// restores the previous selection and releases every handle, so a failed
/// capture cannot leak GDI objects.
struct Canvas {
    screen: HDC,
    memory: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    width: i32,
    height: i32,
}

impl Canvas {
    fn new(width: i32, height: i32) -> CuaResult<Self> {
        if width <= 0 || height <= 0 {
            return Err(backend(format!(
                "the capture surface is {width}x{height} pixels"
            )));
        }
        let screen = unsafe { GetDC(None) };
        if screen.0.is_null() {
            return Err(backend("could not get the screen device context"));
        }
        let memory = unsafe { CreateCompatibleDC(Some(screen)) };
        if memory.0.is_null() {
            unsafe { ReleaseDC(None, screen) };
            return Err(backend("could not create a memory device context"));
        }
        let bitmap = unsafe { CreateCompatibleBitmap(screen, width, height) };
        if bitmap.0.is_null() {
            unsafe {
                let _ = DeleteDC(memory);
                ReleaseDC(None, screen);
            }
            return Err(backend("could not create a compatible bitmap"));
        }
        let previous = unsafe { SelectObject(memory, HGDIOBJ(bitmap.0)) };
        Ok(Self {
            screen,
            memory,
            bitmap,
            previous,
            width,
            height,
        })
    }

    fn png(&self) -> CuaResult<Vec<u8>> {
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: self.width,
                // A negative height requests top-down rows.
                biHeight: -self.height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; self.width as usize * self.height as usize * 4];
        let rows = unsafe {
            GetDIBits(
                self.memory,
                self.bitmap,
                0,
                self.height as u32,
                Some(pixels.as_mut_ptr().cast::<c_void>()),
                &mut info,
                DIB_RGB_COLORS,
            )
        };
        if rows == 0 {
            return Err(backend("GetDIBits returned no scan lines"));
        }
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        encode_png(&pixels, self.width as u32, self.height as u32)
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.memory, self.previous);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.memory);
            ReleaseDC(None, self.screen);
        }
    }
}

pub(super) fn capture(
    window: Option<&WindowInfo>,
    admission: &crate::backend::Admission,
) -> CuaResult<Screenshot> {
    match window {
        Some(window) => capture_window(window, admission),
        None => capture_desktop(admission),
    }
}

fn capture_window(
    window: &WindowInfo,
    admission: &crate::backend::Admission,
) -> CuaResult<Screenshot> {
    admission.check()?;
    let capture = platform_windows::wgc::screenshot_window_via_wgc(window.id);
    admission.check()?;
    let (mut pixels, width, height) =
        capture.map_err(|_| backend("Windows Graphics Capture could not capture this window"))?;
    let len = u64::from(width) * u64::from(height);
    if len == 0
        || len.checked_mul(4) != Some(pixels.len() as u64)
        || window.bounds.width <= 0.
        || window.bounds.height <= 0.
    {
        return Err(backend(
            "invalid window frame from Windows Graphics Capture",
        ));
    }
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let png = encode_png(&pixels, width, height)?;
    admission.check()?;
    Ok(Screenshot {
        capture_id: None,
        bounds: window.bounds,
        png,
        width,
        height,
        scale: f64::from(width) / window.bounds.width,
        target: format!("window {} {:?}", window.id, window.title),
        window: Some(window.clone()),
    })
}

fn capture_desktop(admission: &crate::backend::Admission) -> CuaResult<Screenshot> {
    let width = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let height = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    let canvas = Canvas::new(width, height)?;
    admission.check()?;
    unsafe {
        BitBlt(
            canvas.memory,
            0,
            0,
            width,
            height,
            Some(canvas.screen),
            0,
            0,
            SRCCOPY,
        )
    }
    .map_err(|error| backend(format!("blit the primary display: {}", error.message())))?;
    let png = canvas.png()?;
    Ok(Screenshot {
        capture_id: None,
        png,
        width: width as u32,
        height: height as u32,
        scale: 1.0,
        target: "main display".into(),
        bounds: crate::Bounds {
            x: 0.,
            y: 0.,
            width: f64::from(width),
            height: f64::from(height),
        },
        window: None,
    })
}

fn encode_png(pixels: &[u8], width: u32, height: u32) -> CuaResult<Vec<u8>> {
    use image::ImageEncoder as _;
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(pixels, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|error| backend(format!("encode the capture as PNG: {error}")))?;
    Ok(png)
}

fn backend(detail: impl Into<String>) -> CuaError {
    CuaError::Backend {
        backend: NAME,
        detail: detail.into(),
    }
}
