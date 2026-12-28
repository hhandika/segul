//! Nexus parser, support sequential and interleaved format.
use std::fs::File;
use std::io::BufReader;
use std::io::prelude::*;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use colored::Colorize;
use indexmap::IndexSet;
use nom::{IResult, Parser, bytes::complete, character, sequence};

use crate::helper::alphabet;
use crate::helper::sequence::SeqCheck;
use crate::helper::types::{DataType, Header, SeqMatrix};
use crate::parser::{self, InterleavedMatrixBuilder};

/// Parse a nexus file and return a sequence matrix.
pub struct Nexus<'a> {
    input: &'a Path,
    datatype: &'a DataType,
    pub matrix: SeqMatrix,
    pub header: Header,
    pub interleave: bool,
}

impl<'a> Nexus<'a> {
    pub fn new(input: &'a Path, datatype: &'a DataType) -> Self {
        Self {
            input,
            datatype,
            matrix: SeqMatrix::new(),
            header: Header::new(),
            interleave: false,
        }
    }

    /// Parse the file. Panics when the file is invalid.
    /// Use [`Nexus::try_parse`] to get an error instead.
    pub fn parse(&mut self) {
        self.try_parse().unwrap_or_else(|err| panic!("{err:#}"));
    }

    /// Parse the file, returning an error when it is invalid.
    pub fn try_parse(&mut self) -> Result<()> {
        self.read_matrix(false)?;
        ensure!(
            !self.matrix.is_empty(),
            "No sequences found in nexus file {}.",
            self.input.display()
        );
        let mut seq_info = SeqCheck::new();
        seq_info.check(&self.matrix);
        self.header.aligned = seq_info.is_alignment;
        self.check_ntax_matches()?;
        self.check_nchar_matches(seq_info.longest)
    }

    /// Parse only the sequence IDs. Panics when the file is invalid.
    /// Use [`Nexus::try_parse_only_id`] to get an error instead.
    pub fn parse_only_id(&mut self) -> IndexSet<String> {
        self.try_parse_only_id()
            .unwrap_or_else(|err| panic!("{err:#}"))
    }

    /// Parse only the sequence IDs, returning an error when the file is invalid.
    pub fn try_parse_only_id(&mut self) -> Result<IndexSet<String>> {
        let ids = self.read_matrix(true)?;
        parser::warn_duplicate_ids!(self, ids);
        Ok(ids)
    }

    #[cfg(feature = "align")]
    pub(crate) fn parse_id_and_nchar(&mut self) -> (IndexSet<String>, usize) {
        let ids = self.parse_only_id();
        (ids, self.header.nchar)
    }

    /// Stream the file line by line. Header commands are buffered
    /// until their terminating semicolon (they are small),
    /// matrix lines are inserted directly into the matrix
    /// without keeping a copy of the whole block in memory.
    /// When `only_id` is true, sequences are never stored
    /// and the IDs are returned instead.
    fn read_matrix(&mut self, only_id: bool) -> Result<IndexSet<String>> {
        let file = File::open(self.input).with_context(|| self.read_error())?;
        let file_len = parser::regular_file_len(&file).with_context(|| self.read_error())?;
        let mut reader = BufReader::with_capacity(parser::IO_BUF_SIZE, file);
        let mut line = Vec::new();
        reader
            .read_until(b'\n', &mut line)
            .with_context(|| self.read_error())?;
        self.check_nexus(self.line_to_str(&line)?.trim())?;

        let mut ids = IndexSet::new();
        let mut command = String::new();
        let mut in_matrix = false;
        let mut interleaved: Option<InterleavedMatrixBuilder> = None;
        loop {
            line.clear();
            let bytes = reader
                .read_until(b'\n', &mut line)
                .with_context(|| self.read_error())?;
            if bytes == 0 {
                break;
            }
            let done = if in_matrix {
                self.read_matrix_bytes(&line, only_id, &mut ids, interleaved.as_mut())?
            } else {
                let text = self.line_to_str(&line)?;
                in_matrix = self.read_header_line(text, &mut command)?;
                if in_matrix {
                    if !only_id {
                        parser::check_ntax_fits(self.input, file_len, self.header.ntax)?;
                        if self.interleave {
                            interleaved = Some(InterleavedMatrixBuilder::new(
                                self.header.ntax,
                                self.header.nchar,
                            ));
                        } else {
                            self.matrix.reserve(self.header.ntax);
                            self.matrix.reserve_bytes(
                                self.header
                                    .ntax
                                    .saturating_mul(self.header.nchar)
                                    .min(parser::MAX_RESERVE),
                            );
                        }
                    }
                    // Data that follows the matrix command on the same line.
                    self.read_matrix_bytes(
                        command.as_bytes(),
                        only_id,
                        &mut ids,
                        interleaved.as_mut(),
                    )?
                } else {
                    false
                }
            };
            if done {
                break;
            }
        }

        if let Some(builder) = interleaved {
            self.matrix = builder.into_matrix();
        }

        Ok(ids)
    }

    /// Accumulate header commands until a semicolon is found.
    /// Returns true when the matrix command starts.
    fn read_header_line(&mut self, text: &str, command: &mut String) -> Result<bool> {
        let mut rest = text;
        while let Some(pos) = rest.find(';') {
            command.push_str(&rest[..pos]);
            if get_commands(command.trim()) == "matrix" {
                // Matrix terminated on the same line, e.g. `matrix ABCD ACGT;`
                self.strip_matrix_command(command);
                command.push(';');
                return Ok(true);
            }
            self.parse_command(command.trim())?;
            command.clear();
            rest = &rest[pos + 1..];
        }
        command.push_str(rest);
        if get_commands(command.trim()) == "matrix" {
            self.strip_matrix_command(command);
            return Ok(true);
        }
        Ok(false)
    }

    /// Keep only the text after the matrix command.
    fn strip_matrix_command(&mut self, command: &mut String) {
        let trimmed = command.trim_start();
        let data = trimmed["matrix".len()..].to_string();
        *command = data;
    }

    fn parse_command(&mut self, command: &str) -> Result<()> {
        match get_commands(command).as_str() {
            "dimensions" => {
                let tokens = parse_header_tokens(command);
                self.parse_dimensions(&tokens)
            }
            "format" => {
                let tokens = parse_header_tokens(command);
                self.parse_format(&tokens)
            }
            _ => Ok(()),
        }
    }

    /// Parse a matrix line as raw bytes. Returns true when the matrix ends
    /// or, for ID-only parsing, when IDs start repeating.
    fn read_matrix_bytes(
        &mut self,
        line: &[u8],
        only_id: bool,
        ids: &mut IndexSet<String>,
        interleaved: Option<&mut InterleavedMatrixBuilder>,
    ) -> Result<bool> {
        let (data, end) = match memchr::memchr(b';', line) {
            Some(pos) => (&line[..pos], true),
            None => (line, false),
        };
        if let Some((id_bytes, seq_bytes)) = parser::split_id_seq(data) {
            let id = self.line_to_str(id_bytes)?;
            if only_id {
                if ids.contains(id) {
                    return Ok(true);
                }
                ids.insert(id.to_string());
            } else {
                alphabet::validate_seq_bytes(self.input, self.datatype, id, seq_bytes)?;
                if let Some(builder) = interleaved {
                    builder.append_by_id(id, seq_bytes);
                } else {
                    parser::insert_matrix!(self, id, seq_bytes);
                }
            }
        }
        Ok(end)
    }

    fn line_to_str<'b>(&self, line: &'b [u8]) -> Result<&'b str> {
        std::str::from_utf8(line).with_context(|| self.read_error())
    }

    fn read_error(&self) -> String {
        format!("Failed reading nexus file {}", self.input.display())
    }

    fn parse_dimensions(&mut self, blocks: &[String]) -> Result<()> {
        for token in blocks {
            if token.starts_with("ntax") {
                self.header.ntax = self.parse_count(token, "ntax=")?;
            } else if token.starts_with("nchar") {
                self.header.nchar = self.parse_count(token, "nchar=")?;
            }
        }
        Ok(())
    }

    fn parse_format(&mut self, blocks: &[String]) -> Result<()> {
        for token in blocks {
            if token.starts_with("datatype") {
                self.header.datatype = self.parse_datatype(token);
            } else if token.starts_with("missing") {
                self.header.missing = self.parse_char(token, "missing=")?;
            } else if token.starts_with("gap") {
                self.header.gap = self.parse_char(token, "gap=")?;
            } else if token.starts_with("interleave") {
                self.parse_interleave(token);
            }
        }
        Ok(())
    }

    fn parse_interleave(&mut self, tokens: &str) {
        match tokens {
            "interleave=yes" => self.interleave = true,
            "interleave" => self.interleave = true,
            "interleave=no" => self.interleave = false,
            _ => (),
        }
    }

    #[inline]
    fn parse_datatype(&self, input: &str) -> String {
        let tag: IResult<&str, &str> =
            sequence::preceded(complete::tag("datatype="), character::complete::alpha1)
                .parse(input);
        self.parse_string(tag)
    }

    #[inline]
    fn parse_string(&self, tag: IResult<&str, &str>) -> String {
        let mut text = String::new();
        self.convert_nomtag_to_string(tag, &mut text);
        text
    }

    fn parse_char(&self, token: &str, tag: &str) -> Result<char> {
        token
            .replace(tag, "")
            .parse::<char>()
            .ok()
            .with_context(|| {
                format!(
                    "Failed reading `{token}` in nexus file {}. \
                Gap and missing tags must be one character.",
                    self.input.display()
                )
            })
    }

    // Reads the digits after `tag`, ignoring any text after them.
    fn parse_count(&self, token: &str, tag: &str) -> Result<usize> {
        let count: IResult<&str, &str> =
            sequence::preceded(complete::tag(tag), character::complete::digit1).parse(token);
        count
            .ok()
            .and_then(|(_, digits)| digits.parse().ok())
            .with_context(|| {
                format!(
                    "Failed reading `{token}` in nexus file {}. It is not a number.",
                    self.input.display()
                )
            })
    }

    fn convert_nomtag_to_string(&self, tag: IResult<&str, &str>, text: &mut String) {
        match tag {
            Ok((_, out)) => text.push_str(out.trim()),
            Err(_) => eprintln!("Failed parsing nexus header"),
        }
    }

    #[inline]
    fn check_nexus(&self, line: &str) -> Result<()> {
        ensure!(
            line.to_lowercase().starts_with("#nexus"),
            "The file {} is invalid nexus format.",
            self.input.display()
        );
        Ok(())
    }

    fn check_ntax_matches(&self) -> Result<()> {
        ensure!(
            self.matrix.len() == self.header.ntax,
            "Error reading nexus file: {}. \
            The number of taxa does not match the information in the block. \
            In the block: {} \
            and taxa found: {}",
            self.input.display(),
            self.header.ntax,
            self.matrix.len()
        );
        Ok(())
    }

    fn check_nchar_matches(&self, longest: usize) -> Result<()> {
        ensure!(
            self.header.nchar == longest,
            "Error reading nexus file {}, \
            the NCHAR value in the header does not match the sequence length. \
            the value in the block {}. \
            the sequence length {}.",
            self.input.display(),
            self.header.nchar,
            longest
        );
        Ok(())
    }
}

/// Split a header command into lowercase tokens,
/// ignoring the command itself.
fn parse_header_tokens(command: &str) -> Vec<String> {
    command
        .split_whitespace()
        .skip(1)
        .map(|token| token.to_lowercase())
        .collect()
}

fn get_commands(text: &str) -> String {
    let end = text
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    text[..end].to_ascii_lowercase()
}

#[cfg(test)]
mod test {
    use super::*;

    const DNA: DataType = DataType::Dna;
    const AA: DataType = DataType::Aa;

    #[test]
    fn test_nexus_reading_simple() {
        let sample = Path::new("../../tests/files/simple.nex");
        let mut nex = Nexus::new(sample, &DNA);
        nex.parse();
        assert_eq!(1, nex.matrix.len());
    }

    #[test]
    fn test_nexus_reading_complete() {
        let sample = Path::new("../../tests/files/complete.nex");
        let mut nex = Nexus::new(sample, &DNA);
        nex.parse();
        assert_eq!(5, nex.matrix.len());
    }

    #[test]
    fn test_nexus_reading_tabulated() {
        let sample = Path::new("../../tests/files/tabulated.nex");
        let mut nex = Nexus::new(sample, &DNA);
        nex.parse();
        assert_eq!(2, nex.matrix.len());
    }

    #[test]
    fn test_nexus_parsing_object() {
        let sample = Path::new("../../tests/files/complete.nex");
        let mut nex = Nexus::new(sample, &DNA);
        nex.parse();
        assert_eq!(5, nex.header.ntax);
        assert_eq!(802, nex.header.nchar);
        assert_eq!("dna", nex.header.datatype);
        assert_eq!('-', nex.header.gap);
        assert_eq!('?', nex.header.missing);
    }

    #[test]
    fn test_nexus_parse_ntax() {
        let sample = Path::new(".");
        let tax = "ntax=5";
        let nex = Nexus::new(sample, &DNA);
        let res = nex.parse_count(tax, "ntax=").unwrap();
        assert_eq!(5, res);
    }

    #[test]
    fn test_check_match_ntax() {
        let sample = Path::new("../../tests/files/simple.nex");
        let mut nex = Nexus::new(sample, &DNA);
        nex.parse();
    }

    #[test]
    #[should_panic]
    fn test_check_match_ntax_panic() {
        let sample = Path::new("../../tests/files/unmatched_block.nex");
        let mut nex = Nexus::new(sample, &DNA);
        nex.parse();
    }

    #[test]
    #[should_panic]
    fn test_check_invalid_nexus() {
        let sample = Path::new("../../tests/files/simple.fas");
        let mut nex = Nexus::new(sample, &DNA);
        nex.parse();
    }

    #[test]
    #[should_panic]
    fn test_nexus_duplicate_panic() {
        let sample = Path::new("../../tests/files/duplicates.nex");
        let mut nex = Nexus::new(sample, &DNA);
        nex.parse();
    }

    #[test]
    #[should_panic]
    fn test_nexus_space_panic() {
        let sample = Path::new("../../tests/files/idspaces.nex");
        let mut nex = Nexus::new(sample, &DNA);
        nex.parse();
    }

    #[test]
    fn test_nexus_sequence() {
        let sample = Path::new("../../tests/files/tabulated.nex");
        let mut nex = Nexus::new(sample, &DNA);
        nex.parse();
        assert_eq!(Some(b"gatata---".as_slice()), nex.matrix.get("ABEF"));
    }

    #[test]
    fn test_nexus_parse_interleave() {
        let sample = Path::new("../../tests/files/interleave.nex");
        let mut nex = Nexus::new(sample, &DNA);
        nex.parse();
        assert_eq!(3, nex.matrix.len());
    }

    #[test]
    fn test_nexus_parse_interleave_res() {
        let sample = Path::new("../../tests/files/interleave.nex");
        let mut nex = Nexus::new(sample, &DNA);
        nex.parse();
        assert_eq!(Some(b"gatatagatatt".as_slice()), nex.matrix.get("ABCD"));
    }

    #[test]
    fn test_nexus_simple_aa() {
        let sample = Path::new("../../tests/files/simple_aa.nex");
        let mut nex = Nexus::new(sample, &AA);
        nex.parse();
        assert_eq!(Some(b"MAYPMQLGFQDATSPI".as_slice()), nex.matrix.get("ABCE"));
    }

    #[test]
    fn test_nexus_parse_only_id_interleave() {
        let sample = Path::new("../../tests/files/interleave.nex");
        let mut nex = Nexus::new(sample, &DNA);
        let ids = nex.parse_only_id();
        assert_eq!(
            vec!["ABCD", "ABCE", "ABCF"],
            ids.into_iter().collect::<Vec<_>>()
        );
        assert!(nex.matrix.is_empty());
    }

    #[test]
    fn test_nexus_parse_only_id_terminated_line() {
        let sample = Path::new("../../tests/files/tabulated.nex");
        let mut nex = Nexus::new(sample, &DNA);
        let ids = nex.parse_only_id();
        assert_eq!(2, ids.len());
        assert_eq!(2, nex.header.ntax);
    }

    #[test]
    fn test_regex_command() {
        let text = "Matrix\n ABCD AGTC";
        assert_eq!(String::from("matrix"), get_commands(text));
    }

    #[test]
    #[should_panic(expected = "NCHAR value in the header does not match")]
    fn test_nexus_interleave_overflow_nchar_panics() {
        let dir = tempfile::TempDir::with_prefix("nex_oob").unwrap();
        let path = dir.path().join("oob.nex");
        std::fs::write(
            &path,
            "#NEXUS\nbegin data;\ndimensions ntax=2 nchar=4;\n\
             format datatype=dna missing=? gap=- interleave;\nmatrix\n\
             A ACGT\nB ACGT\n\nA TT\nB TT\n;\nend;\n",
        )
        .unwrap();
        let mut nex = Nexus::new(&path, &DNA);
        nex.parse();
    }

    #[test]
    fn test_try_parse_returns_errors() {
        let nexus = |dimensions: &str, format: &str, matrix: &str| {
            format!(
                "#NEXUS\nbegin data;\ndimensions {dimensions};\n\
                format datatype=dna {format};\nmatrix\n{matrix}\n;\nend;\n"
            )
        };
        let tags = "missing=? gap=-";
        let rows = "a ACGT\nb ACGT";
        let huge = "ntax=99999999999999 nchar=4";
        let interleave = "missing=? gap=- interleave";
        let cases = [
            (String::new(), "invalid nexus format"),
            ("@r1\nACGT\n+\nIIII\n".into(), "invalid nexus format"),
            ("#NEXUS\n".into(), "No sequences found"),
            (nexus("ntax=x nchar=4", tags, rows), "`ntax=x`"),
            (nexus("ntax=2 nchar=", tags, rows), "`nchar=`"),
            (nexus("ntax=2 nchar=4", "gap=--", rows), "`gap=--`"),
            (nexus(huge, tags, rows), "more than the file can hold"),
            (nexus(huge, interleave, rows), "more than the file can hold"),
            (nexus("ntax=3 nchar=4", tags, rows), "number of taxa"),
            (nexus("ntax=2 nchar=5", tags, rows), "NCHAR"),
            (
                nexus("ntax=2 nchar=4", tags, "a ACGT\na ACGT"),
                "duplicate IDs",
            ),
            (
                nexus("ntax=2 nchar=4", tags, "a ACGT\nb AC!T"),
                "not a dna sequence",
            ),
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("invalid.nex");
        for (content, expected) in cases {
            std::fs::write(&path, content).unwrap();
            let err = Nexus::new(&path, &DNA).try_parse().unwrap_err();
            let message = format!("{err:#}");
            assert!(message.contains(expected), "{message}");
            assert!(message.contains("invalid.nex"), "{message}");
        }
        std::fs::write(&path, b"#NEXUS\n\xff;\n").unwrap();
        assert!(Nexus::new(&path, &DNA).try_parse().is_err());
        assert!(Nexus::new(&path, &DNA).try_parse_only_id().is_err());
    }

    #[test]
    fn test_try_parse_missing_file() {
        let path = Path::new("../../tests/files/missing.nex");
        assert!(Nexus::new(path, &DNA).try_parse().is_err());
        assert!(Nexus::new(path, &DNA).try_parse_only_id().is_err());
    }
}
