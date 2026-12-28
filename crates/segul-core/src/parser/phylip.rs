//! Phylip parser, supports interleaved and sequential formats.
use std::fs::File;
use std::io::prelude::*;
use std::io::{self, BufReader};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use colored::Colorize;
use indexmap::IndexSet;
use nom::{IResult, Parser, character::complete, sequence};

use crate::helper::alphabet;
use crate::helper::sequence::SeqCheck;
use crate::helper::types::{DataType, Header, SeqMatrix};
use crate::parser::{self, InterleavedMatrixBuilder};

/// Parse a phylip file sequence IDs.
/// return an instance of `IndexSet<String>` containing sequence IDs
///  and header information.
pub struct Phylip<'a> {
    input: &'a Path,
    datatype: &'a DataType,
    pub matrix: SeqMatrix,
    pub header: Header,
}

impl<'a> Phylip<'a> {
    pub fn new(input: &'a Path, datatype: &'a DataType) -> Self {
        Self {
            input,
            datatype,
            matrix: SeqMatrix::new(),
            header: Header::new(),
        }
    }

    /// Parse the file. Panics when the file is invalid.
    /// Use [`Phylip::try_parse`] to get an error instead.
    pub fn parse(&mut self) {
        self.try_parse().unwrap_or_else(|err| panic!("{err:#}"));
    }

    /// Parse the file, returning an error when it is invalid.
    pub fn try_parse(&mut self) -> Result<()> {
        self.parse_matrix()?;
        ensure!(
            !self.matrix.is_empty(),
            "No sequences found in phylip file {}.",
            self.input.display()
        );
        let mut seq_info = SeqCheck::new();
        seq_info.check(&self.matrix);
        self.header.aligned = seq_info.is_alignment;
        self.match_header_datatype();
        self.check_ntax_matches()?;
        self.check_nchar_matches(seq_info.longest)
    }

    /// Parse only the sequence IDs. Panics when the file is invalid.
    /// Use [`Phylip::try_parse_only_id`] to get an error instead.
    pub fn parse_only_id(&mut self) -> IndexSet<String> {
        self.try_parse_only_id()
            .unwrap_or_else(|err| panic!("{err:#}"))
    }

    /// Parse only the sequence IDs, returning an error when the file is invalid.
    pub fn try_parse_only_id(&mut self) -> Result<IndexSet<String>> {
        let mut reader = self.get_header()?;
        let mut line = Vec::new();
        let mut ids = IndexSet::new();
        let mut rows = 0;
        // IDs are only in the first block, stop reading after it.
        while rows < self.header.ntax && self.read_next_line(&mut reader, &mut line)? {
            let text = line.trim_ascii();
            if !text.is_empty() {
                let (id, _) = self.split_id_seq(text)?;
                ids.insert(id.to_string());
                rows += 1;
            }
        }

        parser::warn_duplicate_ids!(self, ids);

        Ok(ids)
    }

    #[cfg(feature = "align")]
    pub(crate) fn parse_id_and_nchar(&mut self) -> (IndexSet<String>, usize) {
        let ids = self.parse_only_id();
        (ids, self.header.nchar)
    }

    fn parse_matrix(&mut self) -> Result<()> {
        let mut reader = self.get_header()?;
        let ntax = self.header.ntax;
        let mut builder = InterleavedMatrixBuilder::new(ntax, self.header.nchar);
        let mut line = Vec::new();
        // Row position within the current block.
        // Rows keep the same order across blocks,
        // so it matches the matrix index.
        let mut pos = 0;
        let mut interleave = false;
        while self.read_next_line(&mut reader, &mut line)? {
            let text = line.trim_ascii();
            if text.is_empty() {
                continue;
            }
            if !interleave {
                let (id, seq_bytes) = self.split_id_seq(text)?;
                if let Some(original_seq) = builder.get_by_id(id) {
                    bail!(
                        "Found duplicate IDs for file {}. \
                        First duplicate ID found: {}. \
                        Both sequences are the same: {}.",
                        self.input.display(),
                        id,
                        original_seq == seq_bytes
                    );
                }
                alphabet::validate_seq_bytes(self.input, self.datatype, id, seq_bytes)?;
                builder.append_by_id(id, seq_bytes);
            } else if let Some(id) = builder.id_at(pos) {
                alphabet::validate_seq_bytes(self.input, self.datatype, id, text)?;
                builder.append_by_index(pos, text);
            }

            pos += 1;
            if pos == ntax {
                pos = 0;
                interleave = true;
            }
        }

        self.matrix = builder.into_matrix();
        Ok(())
    }

    /// Read the next line into a reused byte buffer.
    /// Returns false at the end of the file.
    fn read_next_line<R: BufRead>(&self, reader: &mut R, line: &mut Vec<u8>) -> Result<bool> {
        line.clear();
        let bytes = reader
            .read_until(b'\n', line)
            .with_context(|| self.read_error())?;
        Ok(bytes > 0)
    }

    /// Split a sequential (or first interleaved block) line
    /// into its ID and sequence bytes.
    fn split_id_seq<'b>(&self, line: &'b [u8]) -> Result<(&'b str, &'b [u8])> {
        let (id, seq) = parser::split_id_seq(line).with_context(|| {
            format!(
                "Found an invalid sequence in phylip file {}. Check if IDs contain spaces.",
                self.input.display()
            )
        })?;
        let id = std::str::from_utf8(id).with_context(|| self.read_error())?;
        Ok((id, seq))
    }

    // We return the buffer after reading the header.
    // So we can use the buffer to read the rest of the file.
    fn get_header(&mut self) -> Result<BufReader<File>> {
        let (header_line, file_len, buff) =
            self.read_header_line().with_context(|| self.read_error())?;
        self.parse_header(header_line.trim())?;
        parser::check_ntax_fits(self.input, file_len, self.header.ntax)?;

        Ok(buff)
    }

    fn read_header_line(&self) -> io::Result<(String, Option<u64>, BufReader<File>)> {
        let file = File::open(self.input)?;
        let file_len = parser::regular_file_len(&file)?;
        let mut buff = BufReader::with_capacity(parser::IO_BUF_SIZE, file);
        let mut header_line = String::new();
        buff.read_line(&mut header_line)?;

        Ok((header_line, file_len, buff))
    }

    fn parse_header(&mut self, header_line: &str) -> Result<()> {
        let header: IResult<&str, (&str, &str)> =
            sequence::separated_pair(complete::digit0, complete::space0, complete::digit0)
                .parse(header_line);
        let (tax, chars) = header.map_or(("", ""), |(_, counts)| counts);
        self.header.ntax = self.parse_num(tax, "taxa counts")?;
        self.header.nchar = self.parse_num(chars, "char length")?;
        Ok(())
    }

    fn parse_num(&self, num: &str, name: &str) -> Result<usize> {
        num.parse::<usize>().ok().with_context(|| {
            format!(
                "Failed parsing {name} in file: {}. \
                It is not a number. \
                Make sure it is a relaxed phylip file.",
                self.input.display()
            )
        })
    }

    fn read_error(&self) -> String {
        format!("Failed reading phylip file {}", self.input.display())
    }

    #[inline]
    fn match_header_datatype(&mut self) {
        if let DataType::Aa = self.datatype {
            self.header.datatype = String::from("protein")
        };
    }

    fn check_ntax_matches(&self) -> Result<()> {
        ensure!(
            self.matrix.len() == self.header.ntax,
            "Error reading phylip file: {}. \
            The number of taxa does not match the information in the header. \
            In the header: {} \
            and taxa found: {}",
            self.input.display(),
            self.header.ntax,
            self.matrix.len()
        );
        Ok(())
    }

    #[inline]
    fn check_nchar_matches(&self, longest: usize) -> Result<()> {
        ensure!(
            self.header.nchar == longest,
            "Error reading phylip file {}, \
            The NCHAR value in the header does not match the sequence length. \
            The value in the header {}. \
            The sequence length {}.",
            self.input.display(),
            self.header.nchar,
            longest
        );
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use super::*;

    const DNA: DataType = DataType::Dna;
    const AA: DataType = DataType::Aa;

    #[test]
    fn test_read_phylip_simple() {
        let path = Path::new("../../tests/files/simple.phy");
        let mut phylip = Phylip::new(path, &DNA);
        phylip.parse();

        assert_eq!(2, phylip.header.ntax);
        assert_eq!(4, phylip.header.nchar);
        assert_eq!(2, phylip.matrix.len());
    }

    #[test]
    #[should_panic]
    fn test_read_phylip_invalid() {
        let path = Path::new("../../tests/files/invalid.phy");
        let mut phylip = Phylip::new(path, &DNA);
        phylip.parse();
    }

    #[test]
    fn test_read_phylip_whitespace() {
        let path = Path::new("../../tests/files/whitespaces.phy");
        let mut phylip = Phylip::new(path, &DNA);
        phylip.parse();
        assert_eq!(2, phylip.header.ntax);
        assert_eq!(4, phylip.header.nchar);
        assert_eq!(2, phylip.matrix.len());
    }

    #[test]
    fn test_parse_phylip_header() {
        let header = "2 24";
        let mut phy = Phylip::new(Path::new("."), &DNA);
        phy.parse_header(header).unwrap();

        assert_eq!(2, phy.header.ntax);
        assert_eq!(24, phy.header.nchar);
    }

    #[test]
    fn test_parse_matrix_interleave_phylip() {
        let path = Path::new("../../tests/files/interleave.phy");
        let mut phy = Phylip::new(path, &DNA);
        phy.parse_matrix().unwrap();
        let res = phy.matrix.get("ABCD");
        assert_eq!(Some(b"agccatggaa".as_slice()), res);
    }

    #[test]
    fn test_read_interleave_phylip() {
        let path = Path::new("../../tests/files/interleave.phy");
        let mut phy = Phylip::new(path, &DNA);
        phy.parse();
        let res = phy.matrix.get("ABCD");
        assert_eq!(Some(b"agccatggaa".as_slice()), res);
    }

    #[test]
    fn test_read_int_phylip_whitespaces() {
        let path = Path::new("../../tests/files/interleave_whitespaces.phy");
        let mut phy = Phylip::new(path, &DNA);
        phy.parse();
        let res = phy.matrix.get("ABCD");
        assert_eq!(Some(b"agccatggcc".as_slice()), res);
    }

    #[test]
    #[should_panic]
    fn test_read_interleave_phylip_panic() {
        // The header does not matches the character length.
        let path = Path::new("../../tests/files/invalid_interleave.phy");
        let mut phy = Phylip::new(path, &DNA);
        phy.parse();
    }

    #[test]
    fn test_read_interleave_phylip_id() {
        let path = Path::new("../../tests/files/interleave.phy");
        let mut phy = Phylip::new(path, &DNA);
        let res = phy.parse_only_id();
        assert_eq!(2, res.len());
    }

    #[test]
    fn test_read_sequential_phylip_id() {
        let path = Path::new("../../tests/files/simple.phy");
        let mut phy = Phylip::new(path, &DNA);
        let res = phy.parse_only_id();
        assert_eq!(2, res.len());
        assert!(phy.matrix.is_empty());
    }

    #[test]
    fn test_interleave_phylip_capacity() {
        let path = Path::new("../../tests/files/interleave.phy");
        let mut phy = Phylip::new(path, &DNA);
        phy.parse();
        assert_eq!(phy.matrix.data_capacity(), 20);
    }

    #[test]
    fn test_phylip_simple_aa() {
        let sample = Path::new("../../tests/files/simple_aa.phy");
        let mut phy = Phylip::new(sample, &AA);
        phy.parse();
        let res = b"MAYPMQLGFQDATSPI".as_slice();
        assert_eq!(Some(res), phy.matrix.get("ABCE"));
        assert_eq!(String::from("protein"), phy.header.datatype);
    }

    #[test]
    fn test_try_parse_returns_errors() {
        let cases: [(&[u8], &str); 10] = [
            (b"", "taxa counts"),
            (b"@r1\nACGT\n+\nIIII\n", "taxa counts"),
            (b"2\na ACGT\nb ACGT\n", "char length"),
            (b"0 0\n", "No sequences found"),
            (b"99999999999999 4\na ACGT\n", "more than the file can hold"),
            (b"2 4\na ACGT\n", "number of taxa"),
            (b"2 5\na ACGT\nb ACGT\n", "NCHAR"),
            (b"2 4\na ACGT\na ACGT\n", "duplicate IDs"),
            (b"2 4\na ACGT\nb AC!T\n", "not a dna sequence"),
            (b"2 4\n\xff ACGT\nb ACGT\n", "Failed reading phylip file"),
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("invalid.phy");
        for (content, expected) in cases {
            std::fs::write(&path, content).unwrap();
            let err = Phylip::new(&path, &DNA).try_parse().unwrap_err();
            let message = format!("{err:#}");
            assert!(message.contains(expected), "{message}");
            assert!(message.contains("invalid.phy"), "{message}");
        }
    }

    #[test]
    fn test_try_parse_missing_file() {
        let path = Path::new("../../tests/files/missing.phy");
        assert!(Phylip::new(path, &DNA).try_parse().is_err());
        assert!(Phylip::new(path, &DNA).try_parse_only_id().is_err());
    }

    #[test]
    fn test_try_parse_only_id_invalid() {
        let path = Path::new("../../tests/files/invalid.phy");
        let err = Phylip::new(path, &DNA).try_parse_only_id().unwrap_err();
        assert!(err.to_string().contains("Check if IDs contain spaces"));
    }
}
