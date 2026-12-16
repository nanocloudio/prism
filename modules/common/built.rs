//! What this build has: the capabilities its variant's features name, never
//! its CPU or its device, and the sizes that go with them. Each capability
//! is a cargo feature of its own, and the code it holds is under that
//! feature alone, at its own place; here they are gathered for the code that
//! folds on them. Only modules built in variants include this file; the
//! compiler, which serves every build, reads `caps.rs` alone.

use super::caps::{
    self, CAP_ANIMATIONS, CAP_BIDI_LAYOUT, CAP_COMPILES, CAP_EMBED, CAP_FALLBACK, CAP_FLOAT_WRAP,
    CAP_GROUPS, CAP_MEDIA, CAP_NESTED, CAP_PAGED, CAP_RASTER, CAP_RUN_PICTURES, CAP_SHAPING,
    CAP_SMIL, CAP_SNAP, CAP_TABLES, CAP_TEXT,
};

/// `cap` where the build has its feature.
const fn held(has: bool, cap: u32) -> u32 {
    if has {
        cap
    } else {
        0
    }
}

/// Every build draws text, has media elements and shows nested documents.
#[allow(
    unexpected_cfgs,
    reason = "`paged` is a feature of the modules that draw pages; the others do not declare it"
)]
pub const CAPS: u32 = CAP_TEXT
    | CAP_MEDIA
    | CAP_NESTED
    | CAP_EMBED
    | held(cfg!(feature = "tables"), CAP_TABLES)
    | held(cfg!(feature = "compiles"), CAP_COMPILES)
    | held(cfg!(feature = "animations"), CAP_ANIMATIONS)
    | held(cfg!(feature = "shaping"), CAP_SHAPING)
    | held(cfg!(feature = "paged"), CAP_PAGED)
    | held(cfg!(feature = "raster"), CAP_RASTER)
    | held(cfg!(feature = "fallback"), CAP_FALLBACK)
    | held(cfg!(feature = "float_wrap"), CAP_FLOAT_WRAP)
    | held(cfg!(feature = "bidi_layout"), CAP_BIDI_LAYOUT)
    | held(cfg!(feature = "snap"), CAP_SNAP)
    | held(cfg!(feature = "groups"), CAP_GROUPS)
    | held(cfg!(feature = "smil"), CAP_SMIL)
    | held(cfg!(feature = "run_pictures"), CAP_RUN_PICTURES);

/// Whether this build has every capability in `caps`.
pub const fn has(caps: u32) -> bool {
    CAPS & caps == caps
}

/// Whether it draws pixels itself (`pixels`, a band at a time) as well as
/// sending its draw list (`draw`, `VideoDraw`). A panel's driver draws the
/// list at scan-out, so a session made for one carries no band or scratch:
/// what it sends is records. A document is the same either way.
pub const RASTERISES: bool = has(CAP_RASTER);

// The capacities it fixes (`caps::stops` and the rest).
pub const STOPS: usize = caps::stops(CAPS) as usize;
pub const FACES: usize = caps::faces(CAPS) as usize;
pub const SEGMENT: usize = caps::segment(CAPS) as usize;
/// The longest `fonts` param: the paths of as many packs. A host's asset
/// paths run to about 90 bytes, and one pack's may be longer.
pub const FONTS_PARAM: usize = if FACES > 1 { 1024 } else { 256 };

// The sizes of a build that draws pixels are a host's, of one that sends
// its draw list a microcontroller's.

/// The size used until a traits record arrives.
pub const FIRST_SIZE: (i32, i32) = if RASTERISES { (960, 540) } else { (480, 480) };
/// Rows a band holds.
pub const BAND_ROWS: i32 = if RASTERISES { 32 } else { 8 };
/// Most records of a list an application sends at a time, until asked for
/// more (`model::MAX_ITEMS`).
pub const LIST_ITEMS: usize = if RASTERISES { 64 } else { 32 };
/// The most bytes a session's state takes, its tables apart (they are its
/// heap's); its build fails above it. What no capacity sizes is 42.9 KB on
/// Thumb and 44.5 on AArch64 with every capability, 11.6 and 12.2 with the
/// fewest.
pub const STATE_MAX: usize = if RASTERISES { 48 * 1024 } else { 14 * 1024 };
