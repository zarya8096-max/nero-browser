use nero_core::{NeroError, Result};
use std::io::{Cursor, Read};

const MAX_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;

/// Pure-Rust Brotli (`br`) decompressor with strict output cap against compression bombs.
pub fn decompress_brotli(input: &[u8]) -> Result<Vec<u8>> {
    let mut reader = brotli_decompressor::Decompressor::new(Cursor::new(input), 4096);
    let mut out = Vec::with_capacity(input.len().saturating_mul(3).min(1024 * 1024));
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| NeroError::Compression(format!("brotli decode: {e}")))?;
        if n == 0 {
            break;
        }
        if out.len() + n > MAX_DECOMPRESSED_BYTES {
            return Err(NeroError::Compression(
                "decompressed brotli response exceeds 64MB cap".into(),
            ));
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

/// Pure-Rust Zstandard (`zstd`) decompressor with strict output cap against compression bombs.
pub fn decompress_zstd(input: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(Cursor::new(input))
        .map_err(|e| NeroError::Compression(format!("zstd init: {e}")))?;
    let mut out = Vec::with_capacity(input.len().saturating_mul(3).min(1024 * 1024));
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = decoder
            .read(&mut buf)
            .map_err(|e| NeroError::Compression(format!("zstd decode: {e}")))?;
        if n == 0 {
            break;
        }
        if out.len() + n > MAX_DECOMPRESSED_BYTES {
            return Err(NeroError::Compression(
                "decompressed zstd response exceeds 64MB cap".into(),
            ));
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

/// Pure-Rust RFC 1952 GZIP decompressor.
pub fn decompress_gzip(input: &[u8]) -> Result<Vec<u8>> {
    if input.len() < 18 || input[0] != 0x1F || input[1] != 0x8B || input[2] != 8 {
        return Err(NeroError::Compression("invalid gzip header".into()));
    }
    let flg = input[3];
    let mut pos = 10usize;
    if flg & 0x04 != 0 {
        if pos + 2 > input.len() {
            return Err(NeroError::Compression("truncated gzip FEXTRA".into()));
        }
        let xlen = u16::from_le_bytes([input[pos], input[pos + 1]]) as usize;
        pos += 2 + xlen;
    }
    if flg & 0x08 != 0 {
        while pos < input.len() && input[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    if flg & 0x10 != 0 {
        while pos < input.len() && input[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    if flg & 0x02 != 0 {
        pos += 2;
    }
    if pos >= input.len() {
        return Err(NeroError::Compression("truncated gzip body".into()));
    }
    decompress_deflate(&input[pos..input.len().saturating_sub(8)])
}

/// Pure-Rust RFC 1950 ZLIB decompressor.
pub fn decompress_zlib(input: &[u8]) -> Result<Vec<u8>> {
    if input.len() < 6 {
        return Err(NeroError::Compression("truncated zlib stream".into()));
    }
    let cmf = input[0];
    let flg = input[1];
    if (cmf & 0x0F) != 8 || !(((cmf as u16) << 8 | flg as u16).is_multiple_of(31)) {
        return Err(NeroError::Compression("invalid zlib header".into()));
    }
    let start = if flg & 0x20 != 0 { 6 } else { 2 };
    if start >= input.len() {
        return Err(NeroError::Compression("truncated zlib body".into()));
    }
    decompress_deflate(&input[start..input.len().saturating_sub(4)])
}

/// Pure-Rust RFC 1951 DEFLATE decompressor (stored, fixed Huffman, dynamic Huffman).
pub fn decompress_deflate(input: &[u8]) -> Result<Vec<u8>> {
    let mut br = BitReader::new(input);
    let mut out = Vec::with_capacity(input.len() * 3);

    loop {
        let bfinal = br.read_bits(1)?;
        let btype = br.read_bits(2)?;

        match btype {
            0 => {
                br.align_byte();
                let len = br.read_u16_le()? as usize;
                let nlen = br.read_u16_le()? as usize;
                if (len ^ 0xFFFF) != nlen {
                    return Err(NeroError::Compression("deflate stored length mismatch".into()));
                }
                let slice = br.read_aligned_bytes(len)?;
                out.extend_from_slice(slice);
            }
            1 => {
                let (lit_tree, dist_tree) = fixed_trees();
                decode_huffman_block(&mut br, &lit_tree, &dist_tree, &mut out)?;
            }
            2 => {
                let (lit_tree, dist_tree) = read_dynamic_trees(&mut br)?;
                decode_huffman_block(&mut br, &lit_tree, &dist_tree, &mut out)?;
            }
            _ => {
                return Err(NeroError::Compression("invalid deflate block type 3".into()));
            }
        }

        if bfinal != 0 {
            break;
        }
    }

    Ok(out)
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bit_buf: u32,
    bit_count: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            bit_buf: 0,
            bit_count: 0,
        }
    }

    #[inline]
    fn ensure_bits(&mut self, n: u8) -> Result<()> {
        while self.bit_count < n {
            if self.pos >= self.data.len() {
                return Err(NeroError::Compression("unexpected eof in deflate bitstream".into()));
            }
            self.bit_buf |= (self.data[self.pos] as u32) << self.bit_count;
            self.pos += 1;
            self.bit_count += 8;
        }
        Ok(())
    }

    #[inline]
    fn read_bits(&mut self, n: u8) -> Result<u32> {
        if n == 0 {
            return Ok(0);
        }
        self.ensure_bits(n)?;
        let val = self.bit_buf & ((1u32 << n) - 1);
        self.bit_buf >>= n;
        self.bit_count -= n;
        Ok(val)
    }

    fn align_byte(&mut self) {
        let drop = self.bit_count % 8;
        self.bit_buf >>= drop;
        self.bit_count -= drop;
    }

    fn read_u16_le(&mut self) -> Result<u16> {
        let lo = self.read_bits(8)? as u16;
        let hi = self.read_bits(8)? as u16;
        Ok(lo | (hi << 8))
    }

    fn read_aligned_bytes(&mut self, len: usize) -> Result<&'a [u8]> {
        // Put any buffered whole bytes back into position
        let back = (self.bit_count / 8) as usize;
        self.pos -= back;
        self.bit_buf = 0;
        self.bit_count = 0;
        if self.pos + len > self.data.len() {
            return Err(NeroError::Compression("deflate stored block overflow".into()));
        }
        let s = &self.data[self.pos..self.pos + len];
        self.pos += len;
        Ok(s)
    }
}

struct HuffTree {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl HuffTree {
    fn from_lengths(lengths: &[u8]) -> Result<Self> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            if l as usize >= 16 {
                return Err(NeroError::Compression("huffman code length > 15".into()));
            }
            if l > 0 {
                counts[l as usize] += 1;
            }
        }
        let mut offsets = [0u16; 16];
        let mut sum = 0u16;
        for bits in 1..16 {
            offsets[bits] = sum;
            sum += counts[bits];
        }
        let mut symbols = vec![0u16; sum as usize];
        for (sym, &l) in lengths.iter().enumerate() {
            if l > 0 {
                let idx = offsets[l as usize] as usize;
                offsets[l as usize] += 1;
                symbols[idx] = sym as u16;
            }
        }
        Ok(Self { counts, symbols })
    }

    fn decode(&self, br: &mut BitReader<'_>) -> Result<u16> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for len in 1..16 {
            code |= br.read_bits(1)? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                return Ok(self.symbols[(index + (code - first)) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(NeroError::Compression("invalid huffman symbol".into()))
    }
}

fn fixed_trees() -> (HuffTree, HuffTree) {
    let mut lit = [0u8; 288];
    lit[0..144].fill(8);
    lit[144..256].fill(9);
    lit[256..280].fill(7);
    lit[280..288].fill(8);
    let dist = [5u8; 32];
    (
        HuffTree::from_lengths(&lit).unwrap(),
        HuffTree::from_lengths(&dist).unwrap(),
    )
}

fn read_dynamic_trees(br: &mut BitReader<'_>) -> Result<(HuffTree, HuffTree)> {
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let hlit = br.read_bits(5)? as usize + 257;
    let hdist = br.read_bits(5)? as usize + 1;
    let hclen = br.read_bits(4)? as usize + 4;

    let mut code_lengths = [0u8; 19];
    for i in 0..hclen {
        code_lengths[ORDER[i]] = br.read_bits(3)? as u8;
    }
    let code_tree = HuffTree::from_lengths(&code_lengths)?;

    let total = hlit + hdist;
    let mut lengths = Vec::with_capacity(total);
    while lengths.len() < total {
        let sym = code_tree.decode(br)?;
        match sym {
            0..=15 => lengths.push(sym as u8),
            16 => {
                let prev = *lengths
                    .last()
                    .ok_or_else(|| NeroError::Compression("deflate repeat with no prev".into()))?;
                let rep = br.read_bits(2)? as usize + 3;
                for _ in 0..rep {
                    lengths.push(prev);
                }
            }
            17 => {
                let rep = br.read_bits(3)? as usize + 3;
                lengths.resize(lengths.len() + rep, 0);
            }
            18 => {
                let rep = br.read_bits(7)? as usize + 11;
                lengths.resize(lengths.len() + rep, 0);
            }
            _ => return Err(NeroError::Compression("invalid clen sym".into())),
        }
    }
    if lengths.len() < total {
        return Err(NeroError::Compression("truncated dynamic tree lengths".into()));
    }
    let lit_tree = HuffTree::from_lengths(&lengths[..hlit])?;
    let dist_tree = HuffTree::from_lengths(&lengths[hlit..total])?;
    Ok((lit_tree, dist_tree))
}

fn decode_huffman_block(
    br: &mut BitReader<'_>,
    lit_tree: &HuffTree,
    dist_tree: &HuffTree,
    out: &mut Vec<u8>,
) -> Result<()> {
    const LEN_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];

    loop {
        if out.len() > 64 * 1024 * 1024 {
            return Err(NeroError::Compression("decompressed response exceeds 64MB cap".into()));
        }
        let sym = lit_tree.decode(br)? as usize;
        if sym < 256 {
            out.push(sym as u8);
        } else if sym == 256 {
            break;
        } else {
            let lidx = sym - 257;
            if lidx >= LEN_BASE.len() {
                return Err(NeroError::Compression("invalid deflate length code".into()));
            }
            let length = LEN_BASE[lidx] as usize + br.read_bits(LEN_EXTRA[lidx])? as usize;
            let didx = dist_tree.decode(br)? as usize;
            if didx >= DIST_BASE.len() {
                return Err(NeroError::Compression("invalid deflate distance code".into()));
            }
            let dist = DIST_BASE[didx] as usize + br.read_bits(DIST_EXTRA[didx])? as usize;
            if dist == 0 || dist > out.len() {
                return Err(NeroError::Compression("invalid deflate back-reference".into()));
            }
            out.reserve(length);
            for _ in 0..length {
                let b = out[out.len() - dist];
                out.push(b);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_stored_deflate_and_gzip() {
        // Real gzip of "hello nero browser" (produced by standard gzip)
        let gz: &[u8] = &[
            0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0xcb, 0x48, 0xcd, 0xc9,
            0xc9, 0x57, 0xc8, 0x4b, 0x2d, 0xca, 0x57, 0x48, 0x2a, 0xca, 0x2f, 0x2f, 0x4e, 0x2d,
            0x02, 0x00, 0x0b, 0xd8, 0x3b, 0x2d, 0x12, 0x00, 0x00, 0x00,
        ];
        let out = decompress_gzip(gz).unwrap();
        assert_eq!(out, b"hello nero browser");
    }
}
