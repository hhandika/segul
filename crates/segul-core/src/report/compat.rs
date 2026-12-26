//! Backward-compatible deserialization for `RunReport` envelopes (schema v2 or later) and
//! legacy flat `*-report.json` files.

use anyhow::{Context, Result};
use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};

/// The parts of a `RunReport` that hold its statistics.
#[derive(Deserialize)]
struct Envelope<T> {
    schema_version: Option<IgnoredAny>,
    statistics: Option<T>,
}

/// Deserialize a summary payload (`AlignReport`, `ContigReport`,
/// `DistanceReport`, `ReadReport`) from either a `RunReport` JSON
/// (extracting `"statistics"`) or a legacy flat JSON report.
pub fn parse_report_payload<T: DeserializeOwned>(json: &str) -> Result<T> {
    // Read straight into `T`, since reports with thousands of loci are large.
    let envelope = serde_json::from_str::<Envelope<T>>(json);
    match envelope {
        Ok(Envelope {
            schema_version: Some(_),
            statistics: Some(statistics),
        }) => Ok(statistics),
        Ok(_) => serde_json::from_str(json).context("Failed parsing legacy report payload"),
        Err(error) if error.is_data() => {
            Err(error).context("Failed parsing report statistics payload")
        }
        Err(error) => Err(error).context("Invalid JSON report"),
    }
}
