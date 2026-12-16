//! Reads blocked gzip files from any block.

use std::fs::File;
use std::io::{self, BufRead, Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Context, Result};
use flate2::read::GzDecoder;

/// BGZF reader built on `flate2`, supporting 64-bit virtual offset seeking.
pub(super) struct BgzfReader {
    pub(super) file: File,
    pub(super) block_offset: u64,
    pub(super) next_block_offset: u64,
    pub(super) buf: Vec<u8>,
    pub(super) pos: usize,
    pub(super) compressed_buf: Vec<u8>,
}

impl BgzfReader {
    pub(super) fn open(path: &Path) -> Result<Self> {
        let file =
            File::open(path).with_context(|| format!("Failed opening {}", path.display()))?;
        Ok(Self {
            file,
            block_offset: 0,
            next_block_offset: 0,
            buf: Vec::new(),
            pos: 0,
            compressed_buf: Vec::new(),
        })
    }

    // Checks whether an opened file at offset 2 starts with a BGZF member.
    pub(super) fn has_bc_subfield(file: &mut File) -> Result<bool> {
        file.seek(SeekFrom::Start(0))?;
        Ok(Self::read_member_header(file)?.is_some())
    }

    pub(super) fn virtual_offset(&self) -> u64 {
        if self.pos < self.buf.len() {
            (self.block_offset << 16) | (self.pos as u64)
        } else {
            self.next_block_offset << 16
        }
    }

    pub(super) fn seek_virtual(&mut self, voffset: u64) -> io::Result<()> {
        let coffset = voffset >> 16;
        let uoffset = (voffset & 0xFFFF) as usize;
        if self.buf.is_empty() || coffset != self.block_offset {
            self.next_block_offset = coffset;
            self.buf.clear();
            self.pos = 0;
            if !self.read_next_member()? {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Unexpected EOF seeking BGZF block",
                ));
            }
        }
        self.pos = uoffset.min(self.buf.len());
        Ok(())
    }

    // Parses a BGZF member header starting at `file`'s current position.
    // Returns `Some((bsize, header_and_extra))` when valid BGZF, or `None`.
    pub(super) fn read_member_header(file: &mut File) -> io::Result<Option<(u16, Vec<u8>)>> {
        let mut fixed = [0u8; 12];
        let mut read = 0usize;
        while read < fixed.len() {
            let n = file.read(&mut fixed[read..])?;
            if n == 0 {
                if read == 0 {
                    return Ok(None);
                }
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Truncated BGZF header",
                ));
            }
            read += n;
        }
        if fixed[0] != 0x1F || fixed[1] != 0x8B || fixed[2] != 8 || (fixed[3] & 0x04) == 0 {
            return Ok(None);
        }
        let xlen = u16::from_le_bytes([fixed[10], fixed[11]]) as usize;
        let mut header = Vec::with_capacity(12 + xlen);
        header.extend_from_slice(&fixed);
        header.resize(12 + xlen, 0);
        file.read_exact(&mut header[12..])?;
        let extra = &header[12..];
        let mut i = 0usize;
        while i + 4 <= xlen {
            let si1 = extra[i];
            let si2 = extra[i + 1];
            let slen = u16::from_le_bytes([extra[i + 2], extra[i + 3]]) as usize;
            i += 4;
            if i + slen > xlen {
                break;
            }
            if si1 == b'B' && si2 == b'C' && slen == 2 {
                let bsize = u16::from_le_bytes([extra[i], extra[i + 1]]);
                if (bsize as usize) + 1 < 12 + xlen + 8 {
                    return Ok(None);
                }
                return Ok(Some((bsize, header)));
            }
            i += slen;
        }
        Ok(None)
    }

    pub(super) fn read_next_member(&mut self) -> io::Result<bool> {
        loop {
            self.file.seek(SeekFrom::Start(self.next_block_offset))?;
            let Some((bsize, header)) = Self::read_member_header(&mut self.file)? else {
                // Distinguish clean EOF from trailing non-BGZF data.
                let pos = self.file.stream_position()?;
                let end = self.file.seek(SeekFrom::End(0))?;
                if pos == end {
                    return Ok(false);
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Non-BGZF gzip member encountered",
                ));
            };
            let total = bsize as usize + 1;
            self.compressed_buf.resize(total, 0);
            self.compressed_buf[..header.len()].copy_from_slice(&header);
            self.file
                .read_exact(&mut self.compressed_buf[header.len()..])?;
            self.buf.clear();
            let mut decoder = GzDecoder::new(self.compressed_buf.as_slice());
            decoder.read_to_end(&mut self.buf)?;
            self.block_offset = self.next_block_offset;
            self.next_block_offset += total as u64;
            self.pos = 0;
            if !self.buf.is_empty() {
                return Ok(true);
            }
        }
    }
}

impl Read for BgzfReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let avail = self.fill_buf()?;
        let n = avail.len().min(out.len());
        out[..n].copy_from_slice(&avail[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl BufRead for BgzfReader {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos >= self.buf.len() && !self.read_next_member()? {
            return Ok(&[]);
        }
        Ok(&self.buf[self.pos..])
    }

    fn consume(&mut self, amt: usize) {
        self.pos = (self.pos + amt).min(self.buf.len());
    }
}
