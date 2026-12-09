//! Color library shared by segul plots, the terminal viewers, and apps
//! built on segul-core (such as the segui GUI).
//!
//! Generic color types, palettes, colormaps, WCAG 2.2 contrast helpers,
//! CIELAB color differences, CVD simulation, and chart chrome tokens are
//! provided by [`segul_plot::color`] and re-exported here alongside
//! [`residue::ResiduePalette`] for alignment viewers.
pub use segul_plot::color::{
    AA_LARGE_TEXT, AA_TEXT, Colormap, ColormapKind, CvdKind, Lab, NON_TEXT, Palette, Rgb, Theme,
    best_text_on, blend, contrast_ratio, delta_e, ensure_contrast, relative_luminance,
    simulate_cvd, ui,
};

pub mod residue;
