//! Shared state: the config, the monitor snapshot and the colour manager.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard};

use crate::config::{AppConfig, ColorPair, MonitorProfile};
use crate::monitors::{self, MonitorSnapshot};
use crate::session;
use crate::sys_colors::{ColorSync, SystemColorManager};

pub struct AppState {
    config_path: PathBuf,
    config: Mutex<AppConfig>,
    monitors: RwLock<MonitorSnapshot>,
    pub colors: SystemColorManager,
    runtime: Mutex<RuntimeState>,
    save_lock: Mutex<()>,
}

#[derive(Default)]
struct RuntimeState {
    paused: bool,
    updating: bool,
    revision: u64,
}

impl AppState {
    /// Loads the config, repairs colours left behind by a crashed run and
    /// captures the original scheme.
    pub fn init(config_path: PathBuf) -> Arc<Self> {
        let mut config = AppConfig::load(&config_path);

        // clean_shutdown == false means the previous run left our colours in
        // place. Restore the saved originals before reading the current colours
        // as the "original" ones. SetSysColors changes die with the logon
        // session, so after a sign-out or reboot there is nothing to repair, and
        // the saved colours may be stale (another theme since then).
        let logon = session::logon_time();
        let same_session = config.logon_time.zip(logon).is_none_or(|(a, b)| a == b);
        let recovery = (!config.clean_shutdown && same_session)
            .then_some(config.saved_originals)
            .flatten();

        let colors = SystemColorManager::capture(recovery);

        config.saved_originals = Some(colors.originals());
        config.clean_shutdown = false;
        config.logon_time = logon;

        let state = Arc::new(Self {
            config_path,
            config: Mutex::new(config),
            monitors: RwLock::new(MonitorSnapshot::default()),
            colors,
            runtime: Mutex::new(RuntimeState::default()),
            save_lock: Mutex::new(()),
        });

        state.refresh_monitors();
        state.save_config();
        state
    }

    pub fn config(&self) -> MutexGuard<'_, AppConfig> {
        self.config.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn monitors(&self) -> RwLockReadGuard<'_, MonitorSnapshot> {
        self.monitors.read().unwrap_or_else(|e| e.into_inner())
    }

    fn runtime(&self) -> MutexGuard<'_, RuntimeState> {
        self.runtime.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn paused(&self) -> bool {
        self.runtime().paused
    }

    pub fn revision(&self) -> u64 {
        self.runtime().revision
    }

    /// Serialize pause/restore with the watcher so it cannot repaint after pause.
    pub fn set_paused(&self, paused: bool) -> Result<(), String> {
        let mut runtime = self.runtime();
        if paused && !self.colors.restore() {
            return Err("Could not restore system colors".into());
        }
        runtime.paused = paused;
        runtime.revision = runtime.revision.wrapping_add(1);
        Ok(())
    }

    pub fn apply_profile(&self, monitor_id: &str) {
        let runtime = self.runtime();
        if runtime.paused || runtime.updating {
            return;
        }
        let colors = self
            .config()
            .active_profile(monitor_id)
            .map(MonitorProfile::colors);
        match colors {
            Some(colors) => self.colors.apply(colors),
            None => self.colors.restore(),
        };
    }

    pub fn preview(&self, colors: ColorPair) -> bool {
        let runtime = self.runtime();
        !runtime.paused && !runtime.updating && self.colors.apply(colors)
    }

    /// Reconciles our state with the actual system colours, see
    /// [`SystemColorManager::sync`]. Returns `true` when the user's own colours
    /// changed: the profile under the cursor then has to be applied again.
    pub fn sync_colors(&self) -> bool {
        let runtime = self.runtime();
        if runtime.updating || self.colors.sync() != ColorSync::NewOriginals {
            return false;
        }
        let originals = self.colors.originals();
        self.update_config(|config| config.saved_originals = Some(originals));
        true
    }

    pub fn invalidate(&self) {
        let mut runtime = self.runtime();
        runtime.revision = runtime.revision.wrapping_add(1);
    }

    pub fn prepare_update(&self) -> Result<(), String> {
        let mut runtime = self.runtime();
        if !self.colors.restore() {
            return Err("Could not restore system colors before updating".into());
        }
        runtime.updating = true;
        // Keep crash recovery armed until we actually exit normally: an
        // installer failure may return control to this same process.
        Ok(())
    }

    pub fn cancel_update(&self) {
        let mut runtime = self.runtime();
        runtime.updating = false;
        runtime.revision = runtime.revision.wrapping_add(1);
    }

    /// Edits the config and immediately writes it to disk.
    pub fn update_config<T>(&self, edit: impl FnOnce(&mut AppConfig) -> T) -> T {
        let result = {
            let mut config = self.config();
            edit(&mut config)
        };
        self.save_config();
        result
    }

    pub fn save_config(&self) {
        let _save = self.save_lock.lock().unwrap_or_else(|e| e.into_inner());
        let config = self.config().clone();
        if let Err(err) = config.save(&self.config_path) {
            tracing::error!(?err, path = ?self.config_path, "could not save the config");
        }
    }

    /// Rebuilds the monitor list and creates profiles for new monitors.
    ///
    /// Profiles of disconnected monitors are deliberately kept: plug the
    /// monitor back in and its colours are still there.
    pub fn refresh_monitors(&self) -> MonitorSnapshot {
        let snapshot = monitors::enumerate();
        tracing::info!(count = snapshot.monitors.len(), "display configuration");

        let mut added = false;
        {
            let mut config = self.config();
            for (index, monitor) in snapshot.monitors.iter().enumerate() {
                config
                    .monitors
                    .entry(monitor.id.clone())
                    .or_insert_with(|| {
                        added = true;
                        tracing::info!(id = %monitor.id, label = %monitor.label, "new monitor");
                        MonitorProfile::for_index(index)
                    });
            }
        }
        if added {
            self.save_config();
        }

        *self.monitors.write().unwrap_or_else(|e| e.into_inner()) = snapshot.clone();
        snapshot
    }

    /// Puts the system colours back and marks the config as cleanly closed.
    ///
    /// Called on exit. Idempotent.
    pub fn shutdown(&self) {
        let mut runtime = self.runtime();
        runtime.updating = true;
        let restored = self.colors.restore();
        self.update_config(|config| config.clean_shutdown = restored);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Rgb;
    use std::sync::atomic::{AtomicBool, Ordering};

    static FAIL: AtomicBool = AtomicBool::new(false);
    static WRITES: Mutex<Vec<ColorPair>> = Mutex::new(Vec::new());

    fn record_colors(colors: ColorPair) -> bool {
        if FAIL.load(Ordering::SeqCst) {
            return false;
        }
        WRITES.lock().unwrap().push(colors);
        true
    }

    #[test]
    fn pause_and_update_block_reapplication_and_failed_restore_preserves_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let originals = ColorPair::new(Rgb::new(1, 2, 3), Rgb::new(4, 5, 6));
        let profile = MonitorProfile::for_index(1);
        let chosen = profile.colors();
        let mut config = AppConfig {
            clean_shutdown: false,
            saved_originals: Some(originals),
            ..AppConfig::default()
        };
        config.monitors.insert("test".into(), profile);
        let state = AppState {
            config_path: dir.path().join("config.json"),
            config: Mutex::new(config),
            monitors: RwLock::new(MonitorSnapshot::default()),
            colors: SystemColorManager::with_setter(originals, record_colors),
            runtime: Mutex::new(RuntimeState::default()),
            save_lock: Mutex::new(()),
        };
        state.apply_profile("test");
        assert_eq!(state.colors.applied(), Some(chosen));
        state.set_paused(true).unwrap();
        let writes = WRITES.lock().unwrap().len();
        state.apply_profile("test");
        state.sync_colors();
        assert!(!state.preview(chosen));
        assert_eq!(WRITES.lock().unwrap().len(), writes);
        assert_eq!(WRITES.lock().unwrap().last(), Some(&originals));

        state.set_paused(false).unwrap();
        state.apply_profile("test");
        state.prepare_update().unwrap();
        assert!(state.colors.applied().is_none());
        state.apply_profile("test");
        assert!(state.colors.applied().is_none());
        state.cancel_update();
        state.apply_profile("test");
        assert_eq!(state.colors.applied(), Some(chosen));

        FAIL.store(true, Ordering::SeqCst);
        assert!(state.set_paused(true).is_err());
        assert!(!state.paused());
        state.shutdown();
        assert!(!AppConfig::load(&state.config_path).clean_shutdown);
        FAIL.store(false, Ordering::SeqCst);
        state.shutdown();
        assert!(AppConfig::load(&state.config_path).clean_shutdown);
    }
}
