use crate::{NeroError, Result};

const HASH_LOG: usize = 14;
const HASH_SIZE: usize = 1 << HASH_LOG;
const MIN_MATCH: usize = 4;
const LAST_LITERALS: usize = 5;
const MF_LIMIT: usize = 12;
const MAX_DISTANCE: usize = 65535;

#[inline]
fn hash4(seq: u32) -> usize {
    ((seq.wrapping_mul(2654435761)) >> (32 - HASH_LOG)) as usize
}

#[inline]
fn read_u32_le(src: &[u8], pos: usize) -> u32 {
    u32::from_le_bytes([src[pos], src[pos + 1], src[pos + 2], src[pos + 3]])
}

/// Fast pure-Rust LZ4 block compressor with a 4-byte little-endian original-length prefix.
/// Used to freeze idle tabs down to ~3-15 KB in RAM with sub-millisecond thaw times.
pub fn compress(src: &[u8]) -> Vec<u8> {
    let len = src.len();
    let mut out = Vec::with_capacity(4 + len + (len / 255) + 16);
    out.extend_from_slice(&(len as u32).to_le_bytes());

    if len == 0 {
        return out;
    }

    if len < MF_LIMIT {
        write_literals(&mut out, src);
        return out;
    }

    let mut table = vec![0u32; HASH_SIZE];
    let mut ip: usize = 0;
    let mut anchor: usize = 0;
    let mflimit = len - MF_LIMIT;
    let matchlimit = len - LAST_LITERALS;

    table[hash4(read_u32_le(src, 0))] = 0;
    ip += 1;

    while ip <= mflimit {
        let h = hash4(read_u32_le(src, ip));
        let candidate = table[h] as usize;
        table[h] = ip as u32;

        if candidate < ip
            && (ip - candidate) <= MAX_DISTANCE
            && read_u32_le(src, candidate) == read_u32_le(src, ip)
        {
            // Found a match of at least 4 bytes.
            let lit_len = ip - anchor;
            let token_pos = out.len();
            out.push(0);

            // Emit literal length extension + literals
            let lit_token = if lit_len >= 15 {
                let mut rem = lit_len - 15;
                while rem >= 255 {
                    out.push(255);
                    rem -= 255;
                }
                out.push(rem as u8);
                15u8
            } else {
                lit_len as u8
            };
            out.extend_from_slice(&src[anchor..ip]);

            // Emit match offset
            let offset = (ip - candidate) as u16;
            out.extend_from_slice(&offset.to_le_bytes());

            // Extend match
            let mut mlen = MIN_MATCH;
            while ip + mlen < matchlimit && src[candidate + mlen] == src[ip + mlen] {
                mlen += 1;
            }

            let match_extra = mlen - MIN_MATCH;
            let match_token = if match_extra >= 15 {
                let mut rem = match_extra - 15;
                while rem >= 255 {
                    out.push(255);
                    rem -= 255;
                }
                out.push(rem as u8);
                15u8
            } else {
                match_extra as u8
            };

            out[token_pos] = (lit_token << 4) | match_token;

            ip += mlen;
            anchor = ip;

            if ip <= mflimit {
                let prev = ip - 2;
                table[hash4(read_u32_le(src, prev))] = prev as u32;
            }
        } else {
            ip += 1;
        }
    }

    // Emit final literals
    write_literals(&mut out, &src[anchor..]);
    out
}

fn write_literals(out: &mut Vec<u8>, lits: &[u8]) {
    let lit_len = lits.len();
    if lit_len >= 15 {
        out.push(15 << 4);
        let mut rem = lit_len - 15;
        while rem >= 255 {
            out.push(255);
            rem -= 255;
        }
        out.push(rem as u8);
    } else {
        out.push((lit_len as u8) << 4);
    }
    out.extend_from_slice(lits);
}

/// Decompresses an LZ4 block previously produced by `compress`.
pub fn decompress(src: &[u8]) -> Result<Vec<u8>> {
    if src.len() < 4 {
        return Err(NeroError::Compression("lz4 input truncated header".into()));
    }
    let expected_len = u32::from_le_bytes([src[0], src[1], src[2], src[3]]) as usize;
    if expected_len > 256 * 1024 * 1024 {
        return Err(NeroError::Compression("lz4 output exceeds 256MB safety cap".into()));
    }
    if expected_len == 0 {
        return Ok(Vec::new());
    }

    let mut out = Vec::with_capacity(expected_len);
    let mut ip = 4usize;

    while ip < src.len() {
        let token = src[ip];
        ip += 1;

        // Literals
        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            loop {
                if ip >= src.len() {
                    return Err(NeroError::Compression("lz4 truncated literal length".into()));
                }
                let b = src[ip] as usize;
                ip += 1;
                lit_len += b;
                if b != 255 {
                    break;
                }
            }
        }

        if ip + lit_len > src.len() {
            return Err(NeroError::Compression("lz4 truncated literals".into()));
        }
        out.extend_from_slice(&src[ip..ip + lit_len]);
        ip += lit_len;

        if ip >= src.len() {
            break;
        }

        // Match offset
        if ip + 2 > src.len() {
            return Err(NeroError::Compression("lz4 truncated match offset".into()));
        }
        let offset = u16::from_le_bytes([src[ip], src[ip + 1]]) as usize;
        ip += 2;
        if offset == 0 || offset > out.len() {
            return Err(NeroError::Compression("lz4 invalid match offset".into()));
        }

        let mut match_len = ((token & 0x0F) as usize) + MIN_MATCH;
        if (token & 0x0F) == 15 {
            loop {
                if ip >= src.len() {
                    return Err(NeroError::Compression("lz4 truncated match length".into()));
                }
                let b = src[ip] as usize;
                ip += 1;
                match_len += b;
                if b != 255 {
                    break;
                }
            }
        }

        if out.len() + match_len > expected_len + 64 {
            return Err(NeroError::Compression("lz4 output overflow".into()));
        }

        // Handle overlapping copies (RLE patterns) safely byte-by-byte when offset < match_len
        let start = out.len() - offset;
        if offset >= match_len {
            let end = start + match_len;
            out.reserve(match_len);
            for i in start..end {
                let b = out[i];
                out.push(b);
            }
        } else {
            out.reserve(match_len);
            for i in 0..match_len {
                let b = out[start + i];
                out.push(b);
            }
        }
    }

    if out.len() != expected_len {
        return Err(NeroError::Compression(format!(
            "lz4 size mismatch: got {}, expected {}",
            out.len(),
            expected_len
        )));
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_html_compresses_strongly() {
        let mut html = String::new();
        for i in 0..200 {
            html.push_str(&format!(
                "<div class=\"product-card\" data-id=\"{i}\"><a href=\"/item/{i}\">Item #{i}</a><span class=\"price\">$19.99</span></div>"
            ));
        }
        let compressed = compress(html.as_bytes());
        assert!(
            compressed.len() < html.len() / 3,
            "expected >3x compression, got {} vs {}",
            compressed.len(),
            html.len()
        );
        let restored = decompress(&compressed).unwrap();
        assert_eq!(restored, html.as_bytes());
    }

    #[test]
    fn roundtrip_edge_cases() {
        for case in [
            b"".as_slice(),
            b"a",
            b"short string",
            &vec![b'A'; 10_000],
            &(0u8..=255).cycle().take(4096).collect::<Vec<u8>>(),
        ] {
            let c = compress(case);
            let d = decompress(&c).unwrap();
            assert_eq!(d, case);
        }
    }
}
