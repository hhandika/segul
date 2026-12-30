//! Charts for segul summary statistics.
//!
//! Plots are built in two steps:
//! 1. A preset reads a summary CSV written by segul and returns a
//!    [`PlotSpec`](spec::PlotSpec), a renderer-agnostic description of the chart.
//! 2. [`TypstExporter`](typst::TypstExporter) writes the spec as PDF, SVG,
//!    PNG, or Typst source. Text uses the fonts in
//!    [`PlotFonts`](fonts::PlotFonts), such as a font bundled with an app.
//!
//! Front ends that draw their own interactive charts (such as the segui app)
//! can use the spec directly and call the exporter only to write files.
//! Series default to ColorBrewer Dark2 and heatmaps to viridis. Okabe-Ito
//! and the Paul Tol palettes stay distinct with color vision deficiencies,
//! and [`color::simulate_cvd`] previews a plot as seen with one.
//!
//! ## Example
//! ```rust
//! use std::path::Path;
//!
//! use segul_core::plot::PlotPreset;
//! use segul_core::plot::align::{AlignPlot, AlignmentPlot};
//! use segul_core::plot::fonts::PlotFonts;
//! use segul_core::plot::spec::{PlotFormat, PlotStyle};
//! use segul_core::plot::typst::TypstExporter;
//!
//! let input = Path::new("../../tests/files/plot/locus_summary.csv");
//! let style = PlotStyle::default();
//! let spec = AlignmentPlot::new(input, &style)
//!     .build(&AlignPlot::PisVsLength)
//!     .unwrap();
//! let fonts = PlotFonts::new();
//! // PDF, SVG, and PNG also need a font.
//! let source = TypstExporter::new(&spec)
//!     .render_bytes(&PlotFormat::Typst, &fonts)
//!     .unwrap();
//! assert!(!source.is_empty());
//! assert!(AlignPlot::all().contains(&"completeness".parse().unwrap()));
//! ```
pub use segul_plot::{batch, fonts, spec, typst};

/// Moved to [`crate::color`]. Kept so `plot::color` paths keep working.
pub use crate::color;

#[cfg(feature = "align")]
pub mod align;
#[cfg(feature = "contig")]
pub mod contig;
#[cfg(feature = "align")]
pub mod distance;
#[cfg(feature = "maf")]
pub mod maf;
#[cfg(feature = "read")]
pub mod read;
#[cfg(feature = "tree")]
pub mod tree;

#[cfg(any(
    feature = "align",
    feature = "contig",
    feature = "maf",
    feature = "read",
    feature = "tree"
))]
mod preset;

/// Named charts built from one kind of segul summary file.
pub trait PlotPreset: Sized + Copy + 'static {
    /// Every preset, in display order.
    fn all() -> &'static [Self];

    /// Name used on the command line, e.g. `pis-vs-length`.
    fn name(&self) -> &'static str;

    /// One-line description of the chart and its input file.
    fn description(&self) -> &'static str;
}
