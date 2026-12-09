//! Renderer-agnostic chart specifications, SVG/PNG/PDF/Typst rendering, and
//! accessible color palettes.
//!
//! `segul-plot` separates chart construction from rendering:
//! 1. Build a [`PlotSpec`](spec::PlotSpec) describing the chart kind, axes,
//!    data series, and [`PlotStyle`](spec::PlotStyle) (always available, even
//!    with `default-features = false`).
//! 2. Export to `.typ` source with [`TypstExporter`](typst::TypstExporter) or
//!    [`TypstDocument`](typst::TypstDocument) (always available), render to SVG,
//!    PNG, or PDF (`pdf` feature) with `PlotRenderer` (`render` feature), or
//!    compile Typst directly to PDF/SVG/PNG (`typst` feature).
//!
//! ## Cargo features
//!
//! | Feature  | Default | Provides                                               |
//! |----------|---------|--------------------------------------------------------|
//! | `render` | Yes     | SVG/PNG rendering (`plotters`, `resvg`, `usvg`, `log`) |
//! | `pdf`    | No      | PDF export via `svg2pdf` (enables `render`)            |
//! | `typst`  | No      | Embedded Typst compiler for PDF, SVG, and PNG output   |
//!
//! ## Example
//! ```rust
//! use segul_plot::color::{Palette, Rgb, contrast_ratio, ensure_contrast, NON_TEXT};
//! use segul_plot::spec::{ChartKind, PlotSpec, Series};
//!
//! let mut spec = PlotSpec::new("Example", ChartKind::Scatter, "x", "y");
//! spec.series.push(Series::xy("a", vec![1.0, 2.0], vec![3.0, 4.0]));
//! assert!(spec.validate().is_ok());
//!
//! let yellow = Palette::OkabeIto.colors(7)[6];
//! let line = ensure_contrast(yellow, Rgb::WHITE, NON_TEXT);
//! assert!(contrast_ratio(line, Rgb::WHITE) >= NON_TEXT);
//! ```
#![cfg_attr(docsrs, feature(doc_cfg))]

pub mod color;
mod layout;
pub mod spec;
pub mod typst;

#[cfg(any(feature = "render", feature = "typst"))]
pub mod batch;
#[cfg(any(feature = "render", feature = "typst"))]
pub mod fonts;
#[cfg(any(feature = "render", feature = "typst"))]
pub mod render;
