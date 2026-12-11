use crate::arena::{Attr, Document, Node, NodeFlags, NodeId, NodeKind};
use nero_core::{lz4, NeroError, Result, Sym};
use std::collections::HashMap;

const MAGIC: &[u8; 4] = b"NDM1";

/// Compact binary serialization + LZ4 compression of a full `Document`.
/// Enables freezing idle tabs down to ~3-12 KB in RAM with sub-millisecond thaw.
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
            + self.nodes.len() * 24
            + self.attrs.len() * 12
            + self.text_slab.len()
            + self.form_values.len() * 16;
        let mut buf = Vec::with_capacity(est);

        buf.extend_from_slice(MAGIC);
        buf.push(u8::from(self.quirks_mode));
        write_opt_u32(&mut buf, self.focused_node.map(|n| n.0));

        // Nodes
        write_u32(&mut buf, self.nodes.len() as u32);
        for n in &self.nodes {
            buf.push(n.kind as u8);
            buf.extend_from_slice(&n.flags.bits().to_le_bytes());
            write_u32(&mut buf, n.tag.as_u32());
            write_opt_u32(&mut buf, n.parent.map(|x| x.0));
            write_opt_u32(&mut buf, n.first_child.map(|x| x.0));
            write_opt_u32(&mut buf, n.last_child.map(|x| x.0));
            write_opt_u32(&mut buf, n.prev_sibling.map(|x| x.0));
            write_opt_u32(&mut buf, n.next_sibling.map(|x| x.0));
            write_u32(&mut buf, n.attr_start);
            buf.extend_from_slice(&n.attr_len.to_le_bytes());
            write_u32(&mut buf, n.text_start);
            write_u32(&mut buf, n.text_len);
        }

        // Attrs
        write_u32(&mut buf, self.attrs.len() as u32);
        for a in &self.attrs {
            write_u32(&mut buf, a.name.as_u32());
            write_u32(&mut buf, a.val_start);
            write_u32(&mut buf, a.val_len);
        }

        // Text slab
        let slab = self.text_slab.as_bytes();
        write_u32(&mut buf, slab.len() as u32);
        buf.extend_from_slice(slab);

        // Live form values
        write_u32(&mut buf, self.form_values.len() as u32);
        for (nid, val) in &self.form_values {
            write_u32(&mut buf, nid.0);
            let vb = val.as_bytes();
            write_u32(&mut buf, vb.len() as u32);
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
        let focused_node = r.read_opt_u32()?.map(NodeId);

        let node_len = r.read_u32()? as usize;
        let mut nodes = Vec::with_capacity(node_len);
        for _ in 0..node_len {
            let kind = match r.read_u8()? {
                0 => NodeKind::Document,
                1 => NodeKind::Doctype,
                2 => NodeKind::Element,
                3 => NodeKind::Text,
                4 => NodeKind::Comment,
                k => return Err(NeroError::Serialization(format!("unknown node kind {k}"))),
            };
            let flags = NodeFlags::from_bits_truncate(r.read_u16()?);
            let tag = Sym(r.read_u32()?);
            let parent = r.read_opt_u32()?.map(NodeId);
            let first_child = r.read_opt_u32()?.map(NodeId);
            let last_child = r.read_opt_u32()?.map(NodeId);
            let prev_sibling = r.read_opt_u32()?.map(NodeId);
            let next_sibling = r.read_opt_u32()?.map(NodeId);
            let attr_start = r.read_u32()?;
            let attr_len = r.read_u16()?;
            let text_start = r.read_u32()?;
            let text_len = r.read_u32()?;
            nodes.push(Node {
                kind,
                flags,
                tag,
                parent,
                first_child,
                last_child,
                prev_sibling,
                next_sibling,
                attr_start,
                attr_len,
                text_start,
                text_len,
            });
        }

        let attr_len = r.read_u32()? as usize;
        let mut attrs = Vec::with_capacity(attr_len);
        for _ in 0..attr_len {
            attrs.push(Attr {
                name: Sym(r.read_u32()?),
                val_start: r.read_u32()?,
                val_len: r.read_u32()?,
            });
        }

        let slab_len = r.read_u32()? as usize;
        let slab_bytes = r.read_bytes(slab_len)?;
        let text_slab = std::str::from_utf8(slab_bytes)
            .map_err(|e| NeroError::Serialization(e.to_string()))?
            .to_owned();

        let fv_len = r.read_u32()? as usize;
        let mut form_values = HashMap::with_capacity(fv_len);
        for _ in 0..fv_len {
            let nid = NodeId(r.read_u32()?);
            let vl = r.read_u32()? as usize;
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
fn write_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

#[inline]
fn write_opt_u32(buf: &mut Vec<u8>, v: Option<u32>) {
    write_u32(buf, v.unwrap_or(u32::MAX));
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

    fn read_u16(&mut self) -> Result<u16> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_opt_u32(&mut self) -> Result<Option<u32>> {
        let v = self.read_u32()?;
        Ok(if v == u32::MAX { None } else { Some(v) })
    }
}

#[cfg(test)]
mod tests {
    use crate::parser::parse_html;

    #[test]
    fn freeze_and_thaw_roundtrip() {
        let html = "<!DOCTYPE html><html><head><title>Frozen</title></head><body><main id=\"app\"><button class=\"btn primary\">Go</button></main></body></html>";
        let doc = parse_html(html);
        let frozen = doc.to_frozen_bytes();
        let thawed = crate::Document::from_frozen_bytes(&frozen).unwrap();
        assert_eq!(doc.outer_html(doc.root()), thawed.outer_html(thawed.root()));
    }
}
