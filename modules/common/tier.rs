//! The profile this build holds: the build's variant, never its CPU.
//! A module's `panel` variant builds with the `panel` feature; its
//! `interactive` variant, the default, without. Only modules built in
//! variants include this file; the compiler, which serves every profile,
//! reads `profile.rs` alone.

use super::profile::Profile;

#[cfg(feature = "panel")]
pub const ACTIVE: Profile = super::profile::PANEL;
#[cfg(not(feature = "panel"))]
pub const ACTIVE: Profile = super::profile::INTERACTIVE;
