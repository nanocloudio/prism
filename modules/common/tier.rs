//! What this build holds: the capabilities its variant's features name,
//! never its CPU or its device. Each capability is a cargo feature of its
//! own, and the code it holds is under that feature alone, at its own
//! place; here they are gathered for the code that folds on them. Only
//! modules built in variants include this file; the compiler, which serves
//! every build, reads `profile.rs` alone.

use super::profile::{
    Profile, CAP_ANIMATIONS, CAP_BIDI_LAYOUT, CAP_COMPILES, CAP_EMBED, CAP_FALLBACK,
    CAP_FLOAT_WRAP, CAP_GROUPS, CAP_MEDIA, CAP_NESTED, CAP_PAGED, CAP_RASTER, CAP_RUN_PICTURES,
    CAP_SHAPING, CAP_SMIL, CAP_SNAP, CAP_TABLES, CAP_TEXT, INTERACTIVE, PANEL, SHARP_ONE,
    SHARP_RUNTIME,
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
const CAPS: u32 = CAP_TEXT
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

/// The sizes of a build that draws pixels are a host's, of one that sends
/// its draw list a microcontroller's; those a capability needs go with it.
const SIZES: Profile = if cfg!(feature = "raster") {
    INTERACTIVE
} else {
    PANEL
};

pub const ACTIVE: Profile = Profile {
    caps: CAPS,
    rasterises: cfg!(feature = "raster"),
    sharpness: if cfg!(feature = "run_pictures") {
        SHARP_RUNTIME
    } else {
        SHARP_ONE
    },
    max_faces: if cfg!(feature = "fallback") {
        INTERACTIVE.max_faces
    } else {
        PANEL.max_faces
    },
    max_fonts_param: if cfg!(feature = "fallback") {
        INTERACTIVE.max_fonts_param
    } else {
        PANEL.max_fonts_param
    },
    segment: if cfg!(feature = "shaping") {
        INTERACTIVE.segment
    } else {
        PANEL.segment
    },
    ..SIZES
};
