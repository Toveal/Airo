//! The watcher thread: tracks the cursor, clicks and session events.
//!
//! A global `WH_MOUSE_LL` hook would be the obvious tool here, but it sits in
//! the input path of the entire OS, needs its own message loop and regularly
//! upsets antivirus software — far too much for "which monitor is the cursor
//! on". Polling `GetCursorPos` every 16 ms gives the same answer and intercepts
//! nothing.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter};
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_LBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetSystemMetrics, SM_SWAPBUTTON};

use crate::session::{SessionEvent, SessionWatcher};
use crate::state::AppState;

/// Polling interval. 16 ms is roughly a frame at 60 Hz: a monitor change and a
/// left click are both caught before the system repaints the selection.
const TICK: Duration = Duration::from_millis(16);

/// Compare the system colours with ours every this many ticks (~200 ms). This
/// catches winlogon resetting them (UAC, lock screen) and theme or high
/// contrast changes; `SetSysColors` only runs when they actually differ.
const SYNC_COLORS_EVERY: u32 = 12;

pub const EVENT_MONITOR_CHANGED: &str = "monitor-changed";
pub const EVENT_MONITORS_CHANGED: &str = "monitors-changed";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorChangedPayload {
    pub id: String,
    pub index: u32,
    pub label: String,
}

pub struct Watcher {
    running: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Watcher {
    pub fn start(app: AppHandle, state: Arc<AppState>) -> Self {
        let running = Arc::new(AtomicBool::new(true));
        let (sender, receiver) = mpsc::channel();

        let handle = {
            let running = Arc::clone(&running);
            thread::Builder::new()
                .name("airo-watcher".into())
                .spawn(move || {
                    // The SessionWatcher is stopped by its Drop when this
                    // closure ends, so this thread has to own it.
                    let _session = SessionWatcher::start(sender);
                    poll_loop(&app, &state, &running, &receiver);
                })
                .expect("could not spawn the watcher thread")
        };

        Self {
            running,
            handle: Some(handle),
        }
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(handle) = self.handle.take()
            && handle.join().is_err()
        {
            tracing::error!("the watcher thread panicked");
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Default)]
struct LoopState {
    last_monitor: Option<isize>,
    /// The monitor whose colours are waiting for the first click.
    pending: Option<String>,
    lmb_down: bool,
    tick: u32,
    revision: u64,
}

fn poll_loop(
    app: &AppHandle,
    state: &Arc<AppState>,
    running: &AtomicBool,
    session: &Receiver<SessionEvent>,
) {
    tracing::info!("watcher started");
    let mut loop_state = LoopState::default();

    while running.load(Ordering::Relaxed) {
        thread::sleep(TICK);

        while let Ok(event) = session.try_recv() {
            if matches!(event, SessionEvent::ShutdownRequested) {
                // This thread owns the hidden session window. Restore before
                // returning, because its disappearance tells setup it can
                // safely replace or remove the executable.
                state.shutdown();
                // Shutdown joins this watcher, so schedule it on the UI thread.
                let exit_app = app.clone();
                let _ = app.run_on_main_thread(move || crate::request_exit(&exit_app));
                return;
            }
            handle_session_event(app, state, &mut loop_state, event);
        }

        let revision = state.revision();
        if revision != loop_state.revision {
            loop_state.revision = revision;
            loop_state.last_monitor = None;
            loop_state.pending = None;
        }

        if let Some(handle) = cursor_monitor() {
            handle_cursor(app, state, &mut loop_state, handle);
        }

        handle_mouse_button(state, &mut loop_state);

        loop_state.tick = loop_state.tick.wrapping_add(1);
        if loop_state.tick % SYNC_COLORS_EVERY == 0 && state.sync_colors() {
            // New originals: put this monitor's colours over them again.
            loop_state.last_monitor = None;
        }
    }

    tracing::info!("watcher stopped");
}

// --- Handlers ----------------------------------------------------------------

fn handle_cursor(
    app: &AppHandle,
    state: &Arc<AppState>,
    loop_state: &mut LoopState,
    handle: HMONITOR,
) {
    let raw = handle.0 as isize;
    if loop_state.last_monitor == Some(raw) {
        return;
    }
    loop_state.last_monitor = Some(raw);

    let Some((id, payload)) = ({
        let monitors = state.monitors();
        monitors.by_handle(handle).map(|m| {
            (
                m.id.clone(),
                MonitorChangedPayload {
                    id: m.id.clone(),
                    index: m.index,
                    label: m.label.clone(),
                },
            )
        })
    }) else {
        // The cursor is on a monitor missing from the snapshot, so the
        // configuration changed without a WM_DISPLAYCHANGE. The list will be
        // rebuilt on the next event.
        tracing::warn!(handle = raw, "monitor not found in the snapshot");
        return;
    };

    tracing::debug!(%id, label = %payload.label, "cursor moved to another monitor");
    emit(app, EVENT_MONITOR_CHANGED, payload);

    if state.config().apply_on_click {
        loop_state.pending = Some(id);
    } else {
        apply_for_monitor(state, &id);
    }
}

fn handle_mouse_button(state: &Arc<AppState>, loop_state: &mut LoopState) {
    // SAFETY: GetAsyncKeyState reads global keyboard/mouse state and has no
    // side effects; the high bit means "the button is down right now".
    let down = unsafe { GetAsyncKeyState(i32::from(mouse_buttons().0.0)) } as u16 & 0x8000 != 0;

    let pressed = down && !loop_state.lmb_down;
    loop_state.lmb_down = down;

    if !pressed {
        return;
    }

    if let Some(id) = loop_state.pending.take() {
        apply_for_monitor(state, &id);
    }
}

fn handle_session_event(
    app: &AppHandle,
    state: &Arc<AppState>,
    loop_state: &mut LoopState,
    event: SessionEvent,
) {
    tracing::debug!(?event, "session event");

    match event {
        SessionEvent::DisplayChanged => {
            state.refresh_monitors();
            // The snapshot changed, so the previous HMONITOR means nothing any
            // more; force a fresh detection on the next tick.
            loop_state.last_monitor = None;
            loop_state.pending = None;
            emit(app, EVENT_MONITORS_CHANGED, ());
        }
        SessionEvent::Unlocked
        | SessionEvent::RemoteConnect
        | SessionEvent::ConsoleConnect
        | SessionEvent::Resumed => {
            // winlogon may have reset the colours; put ours back and re-detect
            // the monitor under the cursor.
            state.refresh_monitors();
            state.sync_colors();
            loop_state.last_monitor = None;
            emit(app, EVENT_MONITORS_CHANGED, ());
        }
        // Locking and signing out are not our business: the lock screen lives
        // on the secure desktop and does not use the session's system colours.
        SessionEvent::Locked
        | SessionEvent::Logoff
        | SessionEvent::RemoteDisconnect
        | SessionEvent::Logon
        | SessionEvent::ConsoleDisconnect
        | SessionEvent::ShutdownRequested => {}
    }
}

// --- Helpers -----------------------------------------------------------------

/// The monitor under the cursor. `None` if the position could not be read,
/// for example while the secure desktop is up.
fn cursor_monitor() -> Option<HMONITOR> {
    let mut point = POINT::default();

    // SAFETY: the pointer refers to a local that outlives the call.
    unsafe { GetCursorPos(&mut point) }.ok()?;

    // SAFETY: MONITOR_DEFAULTTONEAREST guarantees a non-null result for any
    // point, including coordinates outside every monitor.
    Some(unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) })
}

/// The (primary, secondary) mouse buttons as virtual keys. `GetAsyncKeyState`
/// reads physical buttons, so the left-handed setting swaps them.
pub(crate) fn mouse_buttons() -> (VIRTUAL_KEY, VIRTUAL_KEY) {
    // SAFETY: GetSystemMetrics only reads a system setting.
    if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0 {
        (VK_RBUTTON, VK_LBUTTON)
    } else {
        (VK_LBUTTON, VK_RBUTTON)
    }
}

/// Applies the monitor's profile; a disabled monitor gets the originals back.
fn apply_for_monitor(state: &Arc<AppState>, monitor_id: &str) {
    state.apply_profile(monitor_id);
}

fn emit<P: Serialize + Clone>(app: &AppHandle, event: &str, payload: P) {
    if let Err(err) = app.emit(event, payload) {
        tracing::warn!(?err, event, "could not send the event to the frontend");
    }
}
