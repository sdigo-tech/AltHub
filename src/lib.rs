//! Alt Hub: a lightweight replacement for Logitech G HUB.
//!
//! Writes to devices go only through the HID++ write allowlist and the protection list in
//! [`protect`]: the user's daily devices are never written to (docs/spec.md).

pub mod config;
pub mod crash;
pub mod guard;
pub mod keymap;
pub mod keys;
pub mod onboard;
pub mod paths;
pub mod protect;
pub mod resolve;
pub mod status;
pub mod update;

#[cfg(windows)]
pub mod win;

/// Tag of WM_COPYDATA commands from `ahub` to the resident ("MGH1").
pub const MGH_COPYDATA: usize = 0x4D47_4831;

/// Whether this build contains device write paths (guarded by [`protect`]).
pub const DEVICE_WRITE_ENABLED: bool = true;
