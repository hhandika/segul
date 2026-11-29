//! Parser for comma or tab delimited files
use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufReader, prelude::*};
use std::path::Path;

use anyhow::{Context, Result, bail};

/// Parse a delimited `.csv` or `.tsv` file and return a vector of `(old, new)` pairs.
///
/// Panics on I/O, extension, or column-count errors. Prefer [`try_parse_delimited_text`]
/// in callers that propagate `Result`.
pub fn parse_delimited_text(fpath: &Path) -> Vec<(String, String)> {
    try_parse_delimited_text(fpath).unwrap_or_else(|err| panic!("{err}"))
}

/// Parse a delimited `.csv` or `.tsv` file and return `(old, new)` pairs without panicking.
///
/// Skips the header row and any blank lines. For `.tsv` files, splits on `'\t'` when a tab
/// character is present (preserving spaces in names) and falls back to whitespace splitting
/// otherwise.
pub fn try_parse_delimited_text(fpath: &Path) -> Result<Vec<(String, String)>> {
    let ext = fpath
        .extension()
        .and_then(OsStr::to_str)
        .map(str::to_ascii_lowercase);
    let is_csv = match ext.as_deref() {
        Some("csv") => true,
        Some("tsv") => false,
        _ => bail!(
            "Unsupported delimited file extension for {}: expected .csv or .tsv",
            fpath.display()
        ),
    };

    let file = File::open(fpath)
        .with_context(|| format!("Failed opening delimited file {}", fpath.display()))?;
    let buff = BufReader::new(file);
    let mut result = Vec::new();

    for (idx, line_res) in buff.lines().enumerate().skip(1) {
        let line = line_res
            .with_context(|| format!("Failed reading line {} in {}", idx + 1, fpath.display()))?;
        if line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = if is_csv {
            line.split(',').map(str::trim).collect()
        } else if line.contains('\t') {
            line.split('\t').map(str::trim).collect()
        } else {
            line.split_whitespace().map(str::trim).collect()
        };
        if parts.len() != 2 {
            bail!(
                "Failed parsing {} at line {}: expected 2 columns, found {}",
                fpath.display(),
                idx + 1,
                parts.len()
            );
        }
        result.push((parts[0].to_string(), parts[1].to_string()));
    }

    Ok(result)
}

#[cfg(test)]
mod test {
    use super::*;
    use tempfile::TempDir;

    macro_rules! test_parse_delimited_text {
        ($name:ident, $fpath:expr_2021, $expected_or:expr_2021,$expected_dest:expr_2021) => {
            #[test]
            fn $name() {
                let result = parse_delimited_text($fpath);
                assert_eq!(result.len(), 1);
                assert_eq!(result[0].0, $expected_or);
                assert_eq!(result[0].1, $expected_dest);
            }
        };
    }

    test_parse_delimited_text!(
        test_parse_csv,
        Path::new("../../tests/files/delimited.csv"),
        "sequence_old",
        "sequence_new"
    );

    test_parse_delimited_text!(
        test_parse_tsv,
        Path::new("../../tests/files/delimited.tsv"),
        "sequence_old",
        "sequence_new"
    );

    #[test]
    fn test_try_parse_delimited_uppercase_blank_lines_and_spaces() {
        let dir = TempDir::with_prefix("delimited-test").unwrap();

        let upper_csv = dir.path().join("NAMES.CSV");
        std::fs::write(&upper_csv, "old,new\nTaxon_A,Rattus_rattus\n\n").unwrap();
        assert_eq!(
            try_parse_delimited_text(&upper_csv).unwrap(),
            vec![("Taxon_A".to_string(), "Rattus_rattus".to_string())]
        );

        let spaced_tsv = dir.path().join("NAMES.TSV");
        std::fs::write(&spaced_tsv, "old\tnew\nPan troglodytes\tPan_troglodytes\n").unwrap();
        assert_eq!(
            try_parse_delimited_text(&spaced_tsv).unwrap(),
            vec![("Pan troglodytes".to_string(), "Pan_troglodytes".to_string())]
        );
    }

    #[test]
    fn test_try_parse_delimited_errors() {
        let dir = TempDir::with_prefix("delimited-err").unwrap();
        assert!(try_parse_delimited_text(&dir.path().join("missing.csv")).is_err());

        let bad_ext = dir.path().join("names.txt");
        std::fs::write(&bad_ext, "old,new\na,b\n").unwrap();
        assert!(try_parse_delimited_text(&bad_ext).is_err());

        let bad_cols = dir.path().join("bad.csv");
        std::fs::write(&bad_cols, "old,new\na,b,c\n").unwrap();
        let err = try_parse_delimited_text(&bad_cols).unwrap_err();
        assert!(err.to_string().contains("line 2"));
    }
}
