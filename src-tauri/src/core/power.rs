//! Prevents the system from suspending during an active download
//! (§4.9 of the spec): `SetThreadExecutionState(ES_SYSTEM_REQUIRED |
//! ES_CONTINUOUS)` while downloading, released when the download completes
//! or pauses. Otherwise, suspend could interrupt USB and Wi-Fi mid-transfer.

use windows_sys::Win32::System::Power::{
    SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED,
};

/// RAII: while this instance is alive, the system will not suspend on its
/// own. `Drop` restores normal behavior. Keep it alive for the entire active
/// download (no longer or shorter), and do not leave it around: a completed
/// download holding it would prevent suspension indefinitely.
pub struct StayAwakeGuard;

impl StayAwakeGuard {
    pub fn acquire() -> Self {
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
        }
        Self
    }
}

impl Drop for StayAwakeGuard {
    fn drop(&mut self) {
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}
