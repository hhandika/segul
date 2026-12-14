//! Helper functions for the SEGUL features.
pub mod alphabet;
#[cfg(feature = "align")]
pub mod concat;
pub mod files;
pub mod finder;
pub mod logger;
pub mod partition;
pub mod progress;
pub mod sequence;
#[cfg(any(feature = "align", feature = "sequence"))]
pub mod translation;
pub mod types;
pub mod utils;
