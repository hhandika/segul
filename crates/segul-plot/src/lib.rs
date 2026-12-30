//! Renderer-agnostic chart specifications, figures drawn with Typst, and
//! accessible color palettes.
//!
//! `segul-plot` separates chart construction from rendering:
//! 1. Build a [`PlotSpec`](spec::PlotSpec) describing the chart kind, axes,
//!    data series, and [`PlotStyle`](spec::PlotStyle).
//! 2. Write it as Typst source with [`TypstExporter`](typst::TypstExporter),
//!    or compile it to PDF, SVG, or PNG (`typst` feature).
//!
//! ## Cargo features
//!
//! | Feature | Default | Provides                                       |
//! |---------|---------|------------------------------------------------|
//! | `typst` | Yes     | PDF, SVG, and PNG output with embedded Typst    |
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

#[cfg(feature = "typst")]
pub mod batch;
#[cfg(feature = "typst")]
pub mod fonts;
