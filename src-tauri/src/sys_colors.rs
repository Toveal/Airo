//! Driving the `COLOR_HIGHLIGHT` / `COLOR_HOTLIGHT` system colours.
//!
//! `SetSysColors` affects the whole user session and broadcasts
//! `WM_SYSCOLORCHANGE` to every top-level window, so it must be called rarely
//! and always rolled back on exit.

use std::sync::Mutex;

use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Gdi::{COLOR_HIGHLIGHT, COLOR_HOTLIGHT, GetSysColor, SetSysColors};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};

use crate::config::{ColorPair, Rgb};

const ELEMENTS: [i32; 2] = [COLOR_HIGHLIGHT.0, COLOR_HOTLIGHT.0];

pub const fn rgb_to_colorref(rgb: Rgb) -> COLORREF {
    COLORREF((rgb.r as u32) | ((rgb.g as u32) << 8) | ((rgb.b as u32) << 16))
}

pub const fn colorref_to_rgb(color: COLORREF) -> Rgb {
    Rgb::new(
        (color.0 & 0xFF) as u8,
        ((color.0 >> 8) & 0xFF) as u8,
        ((color.0 >> 16) & 0xFF) as u8,
    )
}

/// Reads the colours currently set in the system.
pub fn current_system_colors() -> ColorPair {
    // SAFETY: GetSysColor takes a system element index and has no side effects;
    // both indices are constants from windows-rs.
    unsafe {
        ColorPair::new(
            colorref_to_rgb(COLORREF(GetSysColor(COLOR_HIGHLIGHT))),
            colorref_to_rgb(COLORREF(GetSysColor(COLOR_HOTLIGHT))),
        )
    }
}

/// High contrast owns the system colours: painting over them would make the
/// selection unreadable for the people who rely on it.
fn high_contrast() -> bool {
    let mut state = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: cbSize describes the struct the pointer refers to, which outlives
    // the call.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            state.cbSize,
            Some(std::ptr::from_mut(&mut state).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    ok && state.dwFlags.contains(HCF_HIGHCONTRASTON)
}

fn set_system_colors(pair: ColorPair) -> bool {
    let colors = [
        rgb_to_colorref(pair.highlight),
        rgb_to_colorref(pair.hotlight),
    ];

    // SAFETY: both arrays outlive the call and have the same length of 2, which
    // is what the first argument reports.
    let result = unsafe { SetSysColors(ELEMENTS.len() as i32, ELEMENTS.as_ptr(), colors.as_ptr()) };

    if let Err(err) = &result {
        tracing::error!(?err, "SetSysColors failed");
    }
    result.is_ok()
}

#[derive(Debug)]
struct Inner {
    originals: ColorPair,
    applied: Option<ColorPair>,
}

/// What [`SystemColorManager::sync`] found in the system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorSync {
    /// The system shows what we expect.
    Unchanged,
    /// winlogon put the originals back (secure desktop, unlock, reconnect);
    /// ours are set again.
    Reapplied,
    /// Someone else changed the colours (a theme switch, high contrast). They
    /// are the new originals and nothing of ours is applied any more.
    NewOriginals,
}

/// Remembers the user's original colours and knows how to roll back to them.
#[derive(Debug)]
pub struct SystemColorManager {
    inner: Mutex<Inner>,
    read_colors: fn() -> ColorPair,
    set_colors: fn(ColorPair) -> bool,
    high_contrast: fn() -> bool,
}

impl SystemColorManager {
    /// Captures the current colours as the originals.
    ///
    /// `recovery` holds the colours saved by a previous run that ended badly.
    /// When present they are restored first: otherwise a colour we set
    /// ourselves would become the "original" one and the user could never get
    /// their own scheme back.
    pub fn capture(recovery: Option<ColorPair>) -> Self {
        Self::capture_using(recovery, current_system_colors, set_system_colors)
    }

    fn capture_using(
        recovery: Option<ColorPair>,
        read_colors: fn() -> ColorPair,
        set_colors: fn(ColorPair) -> bool,
    ) -> Self {
        if let Some(pair) = recovery {
            tracing::warn!(?pair, "previous run ended badly, restoring colours");
            set_colors(pair);
        }

        let current = read_colors();
        let originals = recovery.unwrap_or(current);
        tracing::info!(?originals, "original system colours saved");

        Self {
            inner: Mutex::new(Inner {
                originals,
                applied: (current != originals).then_some(current),
            }),
            read_colors,
            set_colors,
            high_contrast,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_setter(originals: ColorPair, set_colors: fn(ColorPair) -> bool) -> Self {
        Self {
            inner: Mutex::new(Inner {
                originals,
                applied: None,
            }),
            read_colors: current_system_colors,
            set_colors,
            high_contrast: || false,
        }
    }

    pub fn originals(&self) -> ColorPair {
        self.lock().originals
    }

    /// The colours we have set right now, if they differ from the originals.
    pub fn applied(&self) -> Option<ColorPair> {
        self.lock().applied
    }

    /// Sets a colour pair. Calling it again with the same value is a no-op, to
    /// avoid broadcasting `WM_SYSCOLORCHANGE` for nothing. Does nothing while
    /// high contrast is on.
    pub fn apply(&self, pair: ColorPair) -> bool {
        let mut inner = self.lock();
        if inner.applied == Some(pair) || (self.high_contrast)() {
            return true;
        }

        if !(self.set_colors)(pair) {
            return false;
        }

        inner.applied = Some(pair);
        tracing::debug!(?pair, "system colours applied");
        true
    }

    /// Puts the original colours back. Idempotent.
    pub fn restore(&self) -> bool {
        let mut inner = self.lock();
        if inner.applied.is_none() {
            return true;
        }

        let originals = inner.originals;
        if !(self.set_colors)(originals) {
            return false;
        }

        inner.applied = None;
        tracing::info!(?originals, "original system colours restored");
        true
    }

    /// Compares the system colours with what we expect and reacts to changes
    /// made by others. Only calls `SetSysColors` when something actually
    /// changed, so it is cheap to run often.
    pub fn sync(&self) -> ColorSync {
        let mut inner = self.lock();
        let current = (self.read_colors)();
        match inner.applied {
            Some(pair) if current == pair => ColorSync::Unchanged,
            None if current == inner.originals => ColorSync::Unchanged,
            Some(pair) if current == inner.originals && !(self.high_contrast)() => {
                if (self.set_colors)(pair) {
                    tracing::debug!("system colours were reset, applied again");
                    ColorSync::Reapplied
                } else {
                    ColorSync::Unchanged
                }
            }
            _ => {
                tracing::info!(originals = ?current, "system colours changed by someone else");
                inner.originals = current;
                inner.applied = None;
                ColorSync::NewOriginals
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // Nothing inside the critical section can panic except the Win32 calls
        // themselves, and the state stays consistent even after those.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_crash_recovery_keeps_the_true_originals_and_remains_retryable() {
        let original = ColorPair::new(Rgb::new(1, 2, 3), Rgb::new(4, 5, 6));
        let manager = SystemColorManager::capture_using(
            Some(original),
            || ColorPair::new(Rgb::new(200, 0, 0), Rgb::new(255, 0, 0)),
            |_| false,
        );
        assert_eq!(manager.originals(), original);
        assert!(manager.applied().is_some());
        assert!(!manager.restore());
    }

    // The "system" for sync tests: what GetSysColor returns and whether high
    // contrast is on. Only the sync test touches them.
    static SYSTEM: Mutex<Option<ColorPair>> = Mutex::new(None);
    static HIGH_CONTRAST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    fn manager(originals: ColorPair) -> SystemColorManager {
        *SYSTEM.lock().unwrap() = Some(originals);
        SystemColorManager {
            inner: Mutex::new(Inner {
                originals,
                applied: None,
            }),
            read_colors: || SYSTEM.lock().unwrap().unwrap(),
            set_colors: |pair| {
                *SYSTEM.lock().unwrap() = Some(pair);
                true
            },
            high_contrast: || HIGH_CONTRAST.load(std::sync::atomic::Ordering::SeqCst),
        }
    }

    #[test]
    fn sync_follows_winlogon_resets_theme_changes_and_high_contrast() {
        use std::sync::atomic::Ordering;
        let theme = ColorPair::new(Rgb::new(0, 120, 215), Rgb::new(0, 102, 204));
        let ours = ColorPair::new(Rgb::new(16, 137, 62), Rgb::new(13, 110, 50));
        let colors = manager(theme);

        assert_eq!(colors.sync(), ColorSync::Unchanged);
        assert!(colors.apply(ours));
        assert_eq!(
            colors.sync(),
            ColorSync::Unchanged,
            "no broadcast while nothing changed"
        );

        // winlogon put the theme colours back.
        *SYSTEM.lock().unwrap() = Some(theme);
        assert_eq!(colors.sync(), ColorSync::Reapplied);
        assert_eq!(*SYSTEM.lock().unwrap(), Some(ours));

        // The user switched to another theme: it becomes the new original, so
        // a later restore does not bring the old theme back.
        let new_theme = ColorPair::new(Rgb::new(1, 2, 3), Rgb::new(4, 5, 6));
        *SYSTEM.lock().unwrap() = Some(new_theme);
        assert_eq!(colors.sync(), ColorSync::NewOriginals);
        assert_eq!(colors.originals(), new_theme);
        assert_eq!(colors.applied(), None);

        // High contrast: its colours are adopted and ours are never painted over them.
        HIGH_CONTRAST.store(true, Ordering::SeqCst);
        let contrast = ColorPair::new(Rgb::new(255, 255, 0), Rgb::new(0, 255, 255));
        *SYSTEM.lock().unwrap() = Some(contrast);
        assert_eq!(colors.sync(), ColorSync::NewOriginals);
        assert!(colors.apply(ours));
        assert_eq!(colors.applied(), None);
        assert_eq!(*SYSTEM.lock().unwrap(), Some(contrast));
        HIGH_CONTRAST.store(false, Ordering::SeqCst);
    }

    #[test]
    fn colorref_is_little_endian_bgr() {
        // A Win32 COLORREF is 0x00BBGGRR.
        assert_eq!(rgb_to_colorref(Rgb::new(0x12, 0x34, 0x56)).0, 0x0056_3412);
    }

    #[test]
    fn colorref_roundtrips() {
        for rgb in [
            Rgb::new(0, 0, 0),
            Rgb::new(255, 255, 255),
            Rgb::new(0, 120, 215),
            Rgb::new(1, 2, 3),
        ] {
            assert_eq!(colorref_to_rgb(rgb_to_colorref(rgb)), rgb);
        }
    }

    #[test]
    fn colorref_ignores_high_byte() {
        assert_eq!(
            colorref_to_rgb(COLORREF(0xFF00_0000)),
            Rgb::new(0, 0, 0),
            "the top COLORREF byte is reserved and must not leak into the RGB value"
        );
    }
}
