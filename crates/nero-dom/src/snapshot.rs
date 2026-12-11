use crate::arena::{Attr, Document, Node, NodeFlags, NodeId, NodeKind};
use nero_core::{lz4, sym, NeroError, Result, Sym};
use std::collections::HashMap;

const MAGIC: &[u8; 4] = b"NDM2";

/// Compact delta-varint binary serialization + LZ4 compression of a full `Document`.
/// Encodes parent/child/sibling pointers and slab offsets as zigzag varint deltas,
/// reconstructing `prev_sibling` and `last_child` in O(N) on thaw for 2.5x-4x smaller frozen tabs.
impl Document {
    pub fn to_frozen_bytes(&self) -> Vec<u8> {
        let raw = self.to_bytes();
        lz4::compress(&raw)
    }

    pub fn from_frozen_bytes(compressed: &[u8]) -> Result<Self> {
        let raw = lz4::decompress(compressed)?;
        Self::from_bytes(&raw)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let est = 32
            + self.nodes.len() * 7
            + self.attrs.len() * 4
            + self.text_slab.len()
            + self.form_values.len() * 16;
        let mut buf = Vec::with_capacity(est);

        buf.extend_from_slice(MAGIC);
        buf.push(u8::from(self.quirks_mode));
        write_varint(&mut buf, self.focused_node.map(|n| n.0 + 1).unwrap_or(0));

        // Nodes (delta-varint packed)
        write_varint(&mut buf, self.nodes.len() as u32);
        let mut prev_attr_end: i64 = 0;
        let mut prev_text_end: i64 = 0;

        for (i, n) in self.nodes.iter().enumerate() {
            let idx = i as i64;
            let has_flags = !n.flags.is_empty();
            let has_parent = n.parent.is_some();
            let has_first_child = n.first_child.is_some();
            let has_next_sibling = n.next_sibling.is_some();
            let has_attrs_or_text = n.attr_len > 0 || n.text_len > 0;

            let header = (n.kind as u8 & 0x07)
                | (u8::from(has_flags) << 3)
                | (u8::from(has_parent) << 4)
                | (u8::from(has_first_child) << 5)
                | (u8::from(has_next_sibling) << 6)
                | (u8::from(has_attrs_or_text) << 7);
            buf.push(header);

            if has_flags {
                write_varint(&mut buf, n.flags.bits() as u32);
            }
            if n.kind == NodeKind::Element {
                write_varint(&mut buf, n.tag.as_u32());
            }
            if let Some(p) = n.parent {
                write_zigzag(&mut buf, p.0 as i64 - idx);
            }
            if let Some(fc) = n.first_child {
                write_zigzag(&mut buf, fc.0 as i64 - idx);
            }
            if let Some(ns) = n.next_sibling {
                write_zigzag(&mut buf, ns.0 as i64 - idx);
            }
            if has_attrs_or_text {
                write_varint(&mut buf, n.attr_len as u32);
                if n.attr_len > 0 {
                    write_zigzag(&mut buf, n.attr_start as i64 - prev_attr_end);
                    prev_attr_end = n.attr_start as i64 + n.attr_len as i64;
                }
                write_varint(&mut buf, n.text_len);
                if n.text_len > 0 {
                    write_zigzag(&mut buf, n.text_start as i64 - prev_text_end);
                    prev_text_end = n.text_start as i64 + n.text_len as i64;
                }
            }
        }

        // Attrs (delta-varint packed)
        write_varint(&mut buf, self.attrs.len() as u32);
        let mut prev_val_end: i64 = 0;
        for a in &self.attrs {
            write_varint(&mut buf, a.name.as_u32());
            write_zigzag(&mut buf, a.val_start as i64 - prev_val_end);
            write_varint(&mut buf, a.val_len);
            prev_val_end = a.val_start as i64 + a.val_len as i64;
        }

        // Text slab
        let slab = self.text_slab.as_bytes();
        write_varint(&mut buf, slab.len() as u32);
        buf.extend_from_slice(slab);

        // Live form values
        write_varint(&mut buf, self.form_values.len() as u32);
        for (nid, val) in &self.form_values {
            write_varint(&mut buf, nid.0);
            let vb = val.as_bytes();
            write_varint(&mut buf, vb.len() as u32);
            buf.extend_from_slice(vb);
        }

        buf
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        let mut r = Reader { data, pos: 0 };
        let magic = r.read_bytes(4)?;
        if magic != MAGIC {
            return Err(NeroError::Serialization("invalid nero-dom snapshot magic".into()));
        }
        let quirks_mode = r.read_u8()? != 0;
        let focused_raw = r.read_varint()?;
        let focused_node = if focused_raw == 0 {
            None
        } else {
            Some(NodeId(focused_raw - 1))
        };

        let node_len = r.read_varint()? as usize;
        let mut nodes = Vec::with_capacity(node_len);
        let mut prev_attr_end: i64 = 0;
        let mut prev_text_end: i64 = 0;

        for i in 0..node_len {
            let idx = i as i64;
            let header = r.read_u8()?;
            let kind = match header & 0x07 {
                0 => NodeKind::Document,
                1 => NodeKind::Doctype,
                2 => NodeKind::Element,
                3 => NodeKind::Text,
                4 => NodeKind::Comment,
                k => return Err(NeroError::Serialization(format!("unknown node kind {k}"))),
            };
            let has_flags = (header & 0x08) != 0;
            let has_parent = (header & 0x10) != 0;
            let has_first_child = (header & 0x20) != 0;
            let has_next_sibling = (header & 0x40) != 0;
            let has_attrs_or_text = (header & 0x80) != 0;

            let flags = if has_flags {
                NodeFlags::from_bits_truncate(r.read_varint()? as u16)
            } else {
                NodeFlags::empty()
            };
            let tag = if kind == NodeKind::Element {
                Sym(r.read_varint()?)
            } else {
                sym::EMPTY
            };
            let parent = if has_parent {
                Some(decode_rel_node(idx, r.read_zigzag()?, node_len)?)
            } else {
                None
            };
            let first_child = if has_first_child {
                Some(decode_rel_node(idx, r.read_zigzag()?, node_len)?)
            } else {
                None
            };
            let next_sibling = if has_next_sibling {
                Some(decode_rel_node(idx, r.read_zigzag()?, node_len)?)
            } else {
                None
            };

            let (attr_start, attr_len, text_start, text_len) = if has_attrs_or_text {
                let alen = r.read_varint()? as u16;
                let astart = if alen > 0 {
                    let s = prev_attr_end + r.read_zigzag()?;
                    prev_attr_end = s + alen as i64;
                    s as u32
                } else {
                    0
                };
                let tlen = r.read_varint()?;
                let tstart = if tlen > 0 {
                    let s = prev_text_end + r.read_zigzag()?;
                    prev_text_end = s + tlen as i64;
                    s as u32
                } else {
                    0
                };
                (astart, alen, tstart, tlen)
            } else {
                (0, 0, 0, 0)
            };

            nodes.push(Node {
                kind,
                flags,
                tag,
                parent,
                first_child,
                last_child: None,
                prev_sibling: None,
                next_sibling,
                attr_start,
                attr_len,
                text_start,
                text_len,
            });
        }

        // Reconstruct `prev_sibling` and `last_child` in O(N) with cycle guard
        for i in 0..node_len {
            let Some(fc) = nodes[i].first_child else {
                continue;
            };
            let mut prev: Option<NodeId> = None;
            let mut cur = Some(fc);
            let mut steps = 0usize;
            while let Some(c) = cur {
                if steps > node_len {
                    break;
                }
                steps += 1;
                let ci = c.0 as usize;
                nodes[ci].prev_sibling = prev;
                prev = Some(c);
                cur = nodes[ci].next_sibling;
            }
            nodes[i].last_child = prev;
        }

        let attr_len = r.read_varint()? as usize;
        let mut attrs = Vec::with_capacity(attr_len);
        let mut prev_val_end: i64 = 0;
        for _ in 0..attr_len {
            let name = Sym(r.read_varint()?);
            let val_start = (prev_val_end + r.read_zigzag()?) as u32;
            let val_len = r.read_varint()?;
            prev_val_end = val_start as i64 + val_len as i64;
            attrs.push(Attr {
                name,
                val_start,
                val_len,
            });
        }

        let slab_len = r.read_varint()? as usize;
        let slab_bytes = r.read_bytes(slab_len)?;
        let text_slab = std::str::from_utf8(slab_bytes)
            .map_err(|e| NeroError::Serialization(e.to_string()))?
            .to_owned();

        let fv_len = r.read_varint()? as usize;
        let mut form_values = HashMap::with_capacity(fv_len);
        for _ in 0..fv_len {
            let nid = NodeId(r.read_varint()?);
            let vl = r.read_varint()? as usize;
            let vb = r.read_bytes(vl)?;
            let vs = std::str::from_utf8(vb)
                .map_err(|e| NeroError::Serialization(e.to_string()))?
                .to_owned();
            form_values.insert(nid, vs);
        }

        Ok(Self {
            nodes,
            attrs,
            text_slab,
            form_values,
            focused_node,
            quirks_mode,
        })
    }
}

#[inline]
fn decode_rel_node(base: i64, delta: i64, node_len: usize) -> Result<NodeId> {
    let target = base + delta;
    if target < 0 || (target as usize) >= node_len {
        return Err(NeroError::Serialization("node reference out of range in snapshot".into()));
    }
    Ok(NodeId(target as u32))
}

#[inline]
fn write_varint(buf: &mut Vec<u8>, mut v: u32) {
    while v >= 0x80 {
        buf.push((v as u8 & 0x7F) | 0x80);
        v >>= 7;
    }
    buf.push(v as u8);
}

#[inline]
fn write_zigzag(buf: &mut Vec<u8>, v: i64) {
    let mut z = ((v << 1) ^ (v >> 63)) as u64;
    while z >= 0x80 {
        buf.push((z as u8 & 0x7F) | 0x80);
        z >>= 7;
    }
    buf.push(z as u8);
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.pos + n > self.data.len() {
            return Err(NeroError::Serialization("unexpected eof in dom snapshot".into()));
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn read_u8(&mut self) -> Result<u8> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_varint(&mut self) -> Result<u32> {
        let mut out = 0u32;
        let mut shift = 0u32;
        for _ in 0..5 {
            let b = self.read_u8()?;
            out |= ((b & 0x7F) as u32) << shift;
            if (b & 0x80) == 0 {
                return Ok(out);
            }
            shift += 7;
        }
        Err(NeroError::Serialization("varint overflow in dom snapshot".into()))
    }

    fn read_zigzag(&mut self) -> Result<i64> {
        let mut z = 0u64;
        let mut shift = 0u32;
        for _ in 0..10 {
            let b = self.read_u8()?;
            z |= ((b & 0x7F) as u64) << shift;
            if (b & 0x80) == 0 {
                return Ok(((z >> 1) as i64) ^ -((z & 1) as i64));
            }
            shift += 7;
        }
        Err(NeroError::Serialization("zigzag varint overflow in dom snapshot".into()))
    }
}

#[cfg(test)]
mod tests {
    use crate::parser::parse_html;

    #[test]
    fn freeze_and_thaw_roundtrip() {
        let html = "<!DOCTYPE html><html><head><title>Frozen</title></head><body><main id=\"app\"><button class=\"btn primary\">Go</button><p>Hello <b>World</b></p></main></body></html>";
        let doc = parse_html(html);
        let frozen = doc.to_frozen_bytes();
        let thawed = crate::Document::from_frozen_bytes(&frozen).unwrap();
        assert_eq!(doc.outer_html(doc.root()), thawed.outer_html(thawed.root()));
    }
}
