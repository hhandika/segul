//! Composed figures: trees, tanglegrams, and charts on a grid over one or
//! more pages.
//!
//! A figure is a [`FigureRecipe`]. Its sources name the files they draw, with
//! the [`settings`] that draw them. [`render::FigureRenderer`] turns a recipe
//! into pages, and [`export::FigureExport`] writes them with a report that
//! draws them again.
//!
//! [`FigureRecipe`]: segul_plot::typst::recipe::FigureRecipe

pub mod chart;
mod colors;
pub mod export;
pub mod render;
pub mod settings;
mod standalone;
pub mod style;
pub mod tanglegram;
pub mod tree;
