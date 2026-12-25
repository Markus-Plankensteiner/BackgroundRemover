//! Generated Slint components and helpers for working with their windows.

use crate::picture::Picture;
use slint::{ComponentHandle, Image};
use std::time::Duration;
use windows::Win32::Foundation::HWND;

mod generated {
    #![allow(clippy::all)]
    slint::include_modules!();
}
pub use generated::*;

pub const CAPTION: (u8, u8, u8) = (0x1d, 0x1f, 0x24);

/// Must run once before any window exists. `software` draws with the processor, for computers without OpenGL.
pub fn init_backend(software: bool) -> Result<(), slint::PlatformError> {
    use slint::winit_030::winit::platform::windows::WindowAttributesExtWindows;
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name(if software { "software" } else { "femtovg" }.into())
        // Our own drop handling understands browsers, which winit's does not.
        .with_winit_window_attributes_hook(|a| a.with_drag_and_drop(false))
        .select()
}

/// What a window currently shows, for automated checks.
pub fn snapshot(w: &slint::Window) -> anyhow::Result<Picture> {
    let b = w.take_snapshot()?;
    Ok(Picture { w: b.width(), h: b.height(), px: b.as_bytes().to_vec() })
}

pub fn image(v: crate::worker::View) -> Image {
    Image::from_rgba8_premultiplied(v)
}

pub fn hwnd(w: &slint::Window) -> Option<HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match w.window_handle().window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// Runs `f` as soon as the native window exists, which may be a moment after `show`.
pub fn with_hwnd<T: ComponentHandle + 'static>(w: &T, f: impl Fn(HWND) + 'static) {
    fn attempt<T: ComponentHandle + 'static>(weak: slint::Weak<T>, f: impl Fn(HWND) + 'static, left: u32) {
        let Some(w) = weak.upgrade() else { return };
        match hwnd(w.window()) {
            Some(h) => f(h),
            None if left > 0 => {
                slint::Timer::single_shot(Duration::from_millis(5), move || attempt(weak, f, left - 1));
            }
            None => {}
        }
    }
    attempt(w.as_weak(), f, 200);
}
