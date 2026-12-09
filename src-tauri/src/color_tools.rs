//! On-demand screen sampling and local wallpaper analysis. No background capture.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use image::ImageReader;
use tauri::{State, WebviewWindow};
use windows::Win32::Foundation::{COLORREF, POINT};
use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VIRTUAL_KEY, VK_ESCAPE};
use windows::Win32::UI::Shell::{DesktopWallpaper, IDesktopWallpaper};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
use windows::core::{PCWSTR, PWSTR};

use crate::config::Rgb;
use crate::monitors::MonitorInfo;
use crate::state::AppState;
use crate::sys_colors::colorref_to_rgb;

static PICKING: AtomicBool = AtomicBool::new(false);

struct PickingGuard;
impl Drop for PickingGuard {
    fn drop(&mut self) {
        PICKING.store(false, Ordering::SeqCst);
    }
}

#[tauri::command]
pub async fn pick_screen_color(window: WebviewWindow) -> Result<Option<Rgb>, String> {
    PICKING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .map_err(|_| "A color picker is already active".to_string())?;
    let _guard = PickingGuard;
    window.hide().map_err(|err| err.to_string())?;
    let result = tauri::async_runtime::spawn_blocking(sample_next_click).await;
    // Restore the window on selection, cancellation, timeout and worker errors.
    let _ = window.show();
    let _ = window.set_focus();
    result.map_err(|err| err.to_string())?
}

fn key_down(key: VIRTUAL_KEY) -> bool {
    // SAFETY: reads only the current state of a constant virtual-key code.
    unsafe { GetAsyncKeyState(i32::from(key.0)) as u16 & 0x8000 != 0 }
}

fn sample_next_click() -> Result<Option<Rgb>, String> {
    // Let the hidden window repaint and ignore the click that opened the picker.
    std::thread::sleep(Duration::from_millis(180));
    let started = Instant::now();
    let mut released = false;
    loop {
        let (primary, secondary) = crate::watcher::mouse_buttons();
        if key_down(VK_ESCAPE) || key_down(secondary) || started.elapsed() > Duration::from_secs(30)
        {
            return Ok(None);
        }
        let down = key_down(primary);
        if !down {
            released = true;
        } else if released {
            let mut point = POINT::default();
            // SAFETY: point is a writable local and lives through the call.
            unsafe { GetCursorPos(&mut point) }.map_err(|err| err.to_string())?;
            // SAFETY: null HWND requests the screen DC, released on this same thread.
            let dc = unsafe { GetDC(None) };
            if dc.is_invalid() {
                return Err("Could not read the screen".into());
            }
            // SAFETY: dc is valid and the coordinates came from GetCursorPos.
            let pixel = unsafe { GetPixel(dc, point.x, point.y) };
            // SAFETY: balances the successful GetDC(None) above.
            unsafe { ReleaseDC(None, dc) };
            if pixel == COLORREF(0xffff_ffff) {
                return Err("The selected pixel is unavailable".into());
            }
            return Ok(Some(colorref_to_rgb(pixel)));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[tauri::command]
pub async fn wallpaper_color(
    state: State<'_, Arc<AppState>>,
    monitor_id: String,
) -> Result<Rgb, String> {
    let monitor = state
        .monitors()
        .by_id(&monitor_id)
        .cloned()
        .ok_or_else(|| "Monitor is no longer connected".to_string())?;
    tauri::async_runtime::spawn_blocking(move || analyze_wallpaper(&monitor))
        .await
        .map_err(|err| err.to_string())?
}

struct ComApartment;
impl Drop for ComApartment {
    fn drop(&mut self) {
        // SAFETY: the guard is created only after successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() };
    }
}

struct ComString(PWSTR);
impl Drop for ComString {
    fn drop(&mut self) {
        // SAFETY: IDesktopWallpaper returns strings allocated with CoTaskMemAlloc.
        unsafe { CoTaskMemFree(Some(self.0.0.cast())) };
    }
}

enum WallpaperSource {
    Image(PathBuf),
    Solid(Rgb),
}

fn wallpaper_source(monitor: &MonitorInfo) -> Result<WallpaperSource, String> {
    // SAFETY: this worker owns its COM apartment and balances it with the guard.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .map_err(|err| err.to_string())?;
    let _apartment = ComApartment;
    // SAFETY: COM is initialized; DesktopWallpaper is a system-provided COM class.
    let desktop: IDesktopWallpaper =
        unsafe { CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL) }
            .map_err(|err| err.to_string())?;
    // SAFETY: desktop is a valid interface owned by this apartment.
    let count = unsafe { desktop.GetMonitorDevicePathCount() }.map_err(|err| err.to_string())?;
    for index in 0..count {
        // SAFETY: index is within the count returned by this interface.
        let device = ComString(
            unsafe { desktop.GetMonitorDevicePathAt(index) }.map_err(|err| err.to_string())?,
        );
        // SAFETY: device is a NUL-terminated COM string and lives through this call.
        let rect =
            unsafe { desktop.GetMonitorRECT(PCWSTR(device.0.0)) }.map_err(|err| err.to_string())?;
        if rect.left != monitor.x
            || rect.top != monitor.y
            || rect.right - rect.left != monitor.width
            || rect.bottom - rect.top != monitor.height
        {
            continue;
        }
        // SAFETY: the device path is supplied by the same live COM interface.
        let wallpaper = ComString(
            unsafe { desktop.GetWallpaper(PCWSTR(device.0.0)) }.map_err(|err| err.to_string())?,
        );
        // SAFETY: the owned string is NUL-terminated and has not yet been freed.
        let path = unsafe { wallpaper.0.to_string() }.map_err(|err| err.to_string())?;
        if path.is_empty() {
            // SAFETY: this read-only method uses the valid COM interface.
            let color = unsafe { desktop.GetBackgroundColor() }.map_err(|err| err.to_string())?;
            return Ok(WallpaperSource::Solid(colorref_to_rgb(color)));
        }
        return Ok(WallpaperSource::Image(PathBuf::from(path)));
    }
    Err("Could not find wallpaper for this monitor".into())
}

fn analyze_wallpaper(monitor: &MonitorInfo) -> Result<Rgb, String> {
    let path = match wallpaper_source(monitor)? {
        WallpaperSource::Solid(color) => return Ok(color),
        WallpaperSource::Image(path) => path,
    };
    let mut reader = ImageReader::open(&path)
        .map_err(|err| err.to_string())?
        .with_guessed_format()
        .map_err(|err| err.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(256 * 1024 * 1024);
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|err| err.to_string())?
        .thumbnail(96, 96)
        .to_rgb8();
    dominant_color(
        image
            .pixels()
            .map(|pixel| Rgb::new(pixel[0], pixel[1], pixel[2])),
    )
    .ok_or_else(|| "Wallpaper has no readable pixels".into())
}

/// A small quantized histogram keeps a colored accent instead of averaging it to gray.
fn dominant_color(pixels: impl Iterator<Item = Rgb>) -> Option<Rgb> {
    let mut bins = vec![(0u32, 0u32, 0u32, 0u32); 4096];
    for color in pixels {
        let index = ((color.r as usize >> 4) << 8)
            | ((color.g as usize >> 4) << 4)
            | (color.b as usize >> 4);
        let bin = &mut bins[index];
        bin.0 += 1;
        bin.1 += color.r as u32;
        bin.2 += color.g as u32;
        bin.3 += color.b as u32;
    }
    bins.into_iter()
        .filter(|bin| bin.0 > 0)
        .max_by_key(|&(count, r, g, b)| {
            let spread = r.max(g).max(b) - r.min(g).min(b);
            count * 255 + 3 * spread
        })
        .map(|(count, r, g, b)| Rgb::new((r / count) as u8, (g / count) as u8, (b / count) as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an interactive Windows desktop with static wallpaper"]
    fn reads_the_current_monitors_wallpaper() {
        let monitors = crate::monitors::enumerate();
        assert!(!monitors.monitors.is_empty(), "No active desktop monitors");
        for monitor in &monitors.monitors {
            let color = analyze_wallpaper(monitor).expect("Could not analyze desktop wallpaper");
            println!(
                "Monitor {}: {}, {}, {}",
                monitor.index, color.r, color.g, color.b
            );
        }
    }

    #[test]
    fn wallpaper_preserves_a_dominant_accent_instead_of_averaging_complementary_colors() {
        let pixels = [
            Rgb::new(220, 32, 48),
            Rgb::new(220, 32, 48),
            Rgb::new(24, 80, 220),
        ];
        assert_eq!(
            dominant_color(pixels.into_iter()),
            Some(Rgb::new(220, 32, 48))
        );
    }

    #[test]
    fn monochrome_and_empty_wallpapers_are_handled() {
        assert_eq!(
            dominant_color([Rgb::new(24, 24, 24)].into_iter()),
            Some(Rgb::new(24, 24, 24))
        );
        assert_eq!(dominant_color(std::iter::empty()), None);
    }
}
