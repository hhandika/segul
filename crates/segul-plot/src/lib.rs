//! Renderer-agnostic chart specifications, SVG/PNG/PDF rendering, and
//! accessible color palettes.
//!
//! `segul-plot` separates chart construction from rendering:
//! 1. Build a [`PlotSpec`](spec::PlotSpec) describing the chart kind, axes,
//!    data series, and [`PlotStyle`](spec::PlotStyle) (always available, even
//!    with `default-features = false`).
//! 2. Render to SVG, PNG, or PDF (`pdf` feature) with `PlotRenderer` when the
//!    default `render` feature is enabled, or serialize [`PlotSpec`](spec::PlotSpec)
//!    to JSON for external front ends.
//!
//! ## Cargo features
//!
//! | Feature  | Default | Provides                                               |
//! |----------|---------|--------------------------------------------------------|
//! | `render` | Yes     | SVG/PNG rendering (`plotters`, `resvg`, `usvg`, `log`) |
//! | `pdf`    | No      | PDF export via `svg2pdf` (enables `render`)            |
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
pub mod spec;

#[cfg(feature = "render")]
pub mod batch;
#[cfg(feature = "render")]
pub mod fonts;
#[cfg(feature = "render")]
pub mod render;
