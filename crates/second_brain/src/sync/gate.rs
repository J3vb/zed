use parking_lot::{RwLock, RwLockReadGuard};
use std::sync::atomic::{AtomicBool, Ordering};

/// Shared across folder changes, including opens still running on the background executor.
#[derive(Default)]
pub struct GitSyncGate {
    paused: AtomicBool,
    active: RwLock<()>,
}

impl GitSyncGate {
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    /// Wait off the UI thread for any operation that already passed the check.
    pub fn wait_for_idle(&self) {
        drop(self.active.write());
    }

    pub(super) fn enter(&self) -> Option<RwLockReadGuard<'_, ()>> {
        let guard = self.active.read();
        (!self.is_paused()).then_some(guard)
    }
}
