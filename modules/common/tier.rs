//! What this build holds: the capabilities its variant's features name,
//! never its CPU or its device. Each capability is a cargo feature of its
//! own, and the code it holds is under that feature alone, at its own
//! place; here they are gathered for the code that folds on them. Only
//! modules built in variants include this file; the compiler, which serves
//! every build, reads `profile.rs` alone.

use super::profile::{
    Profile, ANIM_PAINT, CAP_ANIMATIONS, CAP_COMPILES, CAP_EMBED, CAP_MEDIA, CAP_NESTED, CAP_PAGED,
    CAP_SHAPING, CAP_TABLES, CAP_TEXT, INTERACTIVE, PANEL, SHARP_ONE, SHARP_RUNTIME,
};

/// `cap` where the build has its feature.
const fn held(has: bool, cap: u32) -> u32 {
    if has {
        cap
    } else {
        0
    }
}

/// Every build draws text and has media elements.
const CAPS: u32 = CAP_TEXT
    | CAP_MEDIA
    | held(cfg!(feature = "tables"), CAP_TABLES)
    | held(cfg!(feature = "compiles"), CAP_COMPILES)
    | held(cfg!(feature = "animations"), CAP_ANIMATIONS)
    | held(cfg!(feature = "shaping"), CAP_SHAPING)
    | held(cfg!(feature = "nested"), CAP_NESTED)
    | held(cfg!(feature = "embed"), CAP_EMBED)
    | held(cfg!(feature = "paged"), CAP_PAGED);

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
    animates: if cfg!(feature = "animations") {
        ANIM_PAINT
    } else {
        0
    },
    ..SIZES
};
