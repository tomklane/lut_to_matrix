//! A Rust port of **OpenDRT v1.1.0** by Jed Smith
//! (<https://github.com/jedypod/open-display-transform>), GPLv3.
//!
//! The port follows the bundled DCTL (`opendrt/OpenDRT_v1.1.0.1.dctl`, the version used in
//! Resolve for this project) operation for operation in `f32`, so it reproduces Resolve's
//! output to float rounding; `tests/parity.rs` compiles the original DCTL and checks every
//! look, tonescale, creative white, display encoding, input and stickshift setting.
//!
//! - [`Config`]: everything the transform depends on; [`Config::from_presets`] resolves
//!   the DCTL's preset menus.
//! - [`OpenDrt`]: the transform for one [`Config`], with the per-frame constants
//!   precomputed.
//! - [`writer::lut_match_dctl`]: the DCTL with extra "LUT Match" look presets.
//! - [`ToneTint`]: an addition that is not in stock OpenDRT (a level-dependent white
//!   balance after Creative White; `None` in every stock configuration), mirrored
//!   operation for operation by the DCTLs the writer produces (DECISIONS.md D50).
//! - [`HueShape`]: another addition (per-hue chroma, hue and brightness on the RGB ratios;
//!   `None` in every stock configuration), mirrored the same way (DECISIONS.md D52).
//!
//! Not ported: the tonescale overlay (`crv_enable`), which only draws a curve on screen.

mod params;
pub mod film;
pub mod poly;
pub mod shape;
pub mod spline;
pub mod swap;
mod spline_centres;
pub mod tables;
mod transform;
mod wide;
pub mod writer;
mod writer_swap;

pub use params::{
    Config, ADDED_DISPLAY_ENCODINGS, DisplayGamut, Eotf, InputGamut, InputOetf, Kind, LookParams, ParamInfo, Presets, ToneParams,
    ToneTint, TONE_TINT_LO, TONE_TINT_POINTS,
};
pub use film::FilmLayers;
pub use poly::HuePoly;
pub use shape::{HueLayers, HueShape};
pub use spline::HueSpline;
pub use swap::Tonescale;
pub use transform::OpenDrt;

/// A 3×3 matrix, row-major, as the DCTL's `float3x3`.
pub type M3 = [[f32; 3]; 3];

/// The bundled OpenDRT DCTL source, unmodified.
pub const DCTL_SOURCE: &str = include_str!("../opendrt/OpenDRT_v1.1.0.1.dctl");

/// File name of [`DCTL_SOURCE`].
pub const DCTL_FILE_NAME: &str = "OpenDRT_v1.1.0.1.dctl";
