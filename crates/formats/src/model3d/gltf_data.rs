//! glTF binary data: buffers (GLB chunk, data URIs, resolved files), buffer views and accessors,
//! every read bounds-checked against the view and the buffer.

use serde_json::Value;
use std::borrow::Cow;

pub fn arr<'v>(v: &'v Value, key: &str) -> &'v [Value] {
    v.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}
pub fn uint(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(Value::as_u64)
}
pub fn idx(v: &Value, key: &str) -> Option<usize> {
    uint(v, key).and_then(|n| usize::try_from(n).ok())
}
pub fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(|s| s.chars().take(256).collect())
}
pub fn num(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64)
}
pub fn nums(v: &Value, key: &str) -> Vec<f64> {
    arr(v, key).iter().filter_map(Value::as_f64).collect()
}

/// Decode a `data:` URI's base64 payload (`None` when it isn't base64 data).
pub fn data_uri(uri: &str) -> Option<(Option<String>, Option<Vec<u8>>)> {
    let rest = uri.strip_prefix("data:")?;
    let (head, payload) = rest.split_once(',')?;
    let mime = head.split(';').next().filter(|m| !m.is_empty()).map(str::to_string);
    if !head.ends_with(";base64") {
        return Some((mime, None));
    }
    Some((mime, crate::bytes::decode_base64(payload, false)))
}

/// A read-only view of one accessor's elements.
pub struct View<'a> {
    data: &'a [u8],
    start: usize,
    stride: usize,
    comp: u64,
    pub ncomp: usize,
    normalized: bool,
    pub count: usize,
}

pub fn comp_size(comp: u64) -> Option<usize> {
    match comp {
        5120 | 5121 => Some(1),
        5122 | 5123 => Some(2),
        5125 | 5126 => Some(4),
        _ => None,
    }
}

pub fn ncomp_of(ty: &str) -> Option<usize> {
    match ty {
        "SCALAR" => Some(1),
        "VEC2" => Some(2),
        "VEC3" => Some(3),
        "VEC4" | "MAT2" => Some(4),
        "MAT3" => Some(9),
        "MAT4" => Some(16),
        _ => None,
    }
}

/// Why an accessor can't be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// The view or buffer it needs isn't available (external, compressed or absent).
    NoData,
    /// It points outside its buffer view or buffer, or its fields are invalid.
    OutOfBounds,
    /// Sparse accessors are not applied.
    Sparse,
}

pub struct Data<'a> {
    pub buffers: Vec<Option<Cow<'a, [u8]>>>,
    pub json: &'a Value,
}

impl<'a> Data<'a> {
    pub fn accessor(&self, i: usize) -> Option<&Value> {
        arr(self.json, "accessors").get(i)
    }

    /// Bytes of buffer view `i` (checked against its buffer).
    pub fn view_bytes(&self, i: usize) -> Result<(&[u8], Option<usize>), Missing> {
        let bv = arr(self.json, "bufferViews").get(i).ok_or(Missing::OutOfBounds)?;
        let buf = idx(bv, "buffer").ok_or(Missing::OutOfBounds)?;
        let data = self.buffers.get(buf).ok_or(Missing::OutOfBounds)?.as_deref().ok_or(Missing::NoData)?;
        let off = idx(bv, "byteOffset").unwrap_or(0);
        let len = idx(bv, "byteLength").ok_or(Missing::OutOfBounds)?;
        let end = off.checked_add(len).ok_or(Missing::OutOfBounds)?;
        let bytes = data.get(off..end).ok_or(Missing::OutOfBounds)?;
        let stride = idx(bv, "byteStride");
        Ok((bytes, stride))
    }

    /// A checked view of accessor `i`.
    pub fn view(&self, i: usize) -> Result<View<'_>, Missing> {
        let a = self.accessor(i).ok_or(Missing::OutOfBounds)?;
        if a.get("sparse").is_some() {
            return Err(Missing::Sparse);
        }
        let comp = uint(a, "componentType").ok_or(Missing::OutOfBounds)?;
        let csize = comp_size(comp).ok_or(Missing::OutOfBounds)?;
        let ncomp = a.get("type").and_then(Value::as_str).and_then(ncomp_of).ok_or(Missing::OutOfBounds)?;
        let count = idx(a, "count").ok_or(Missing::OutOfBounds)?;
        let bv = idx(a, "bufferView").ok_or(Missing::NoData)?;
        let (bytes, stride) = self.view_bytes(bv)?;
        let elem = csize * ncomp;
        let stride = stride.unwrap_or(elem);
        if stride < elem || stride > 252 && stride != elem {
            return Err(Missing::OutOfBounds);
        }
        let start = idx(a, "byteOffset").unwrap_or(0);
        if count > 0 {
            let last = (count - 1).checked_mul(stride).and_then(|v| v.checked_add(start)).and_then(|v| v.checked_add(elem)).ok_or(Missing::OutOfBounds)?;
            if last > bytes.len() {
                return Err(Missing::OutOfBounds);
            }
        }
        Ok(View { data: bytes, start, stride, comp, ncomp, normalized: a.get("normalized").and_then(Value::as_bool).unwrap_or(false), count })
    }
}

impl View<'_> {
    fn raw(&self, i: usize, c: usize) -> Option<&[u8]> {
        let cs = comp_size(self.comp)?;
        let at = self.start.checked_add(i.checked_mul(self.stride)?)?.checked_add(c.checked_mul(cs)?)?;
        self.data.get(at..at.checked_add(cs)?)
    }

    /// Component `c` of element `i` as a float (normalised integers scaled per the spec).
    pub fn f(&self, i: usize, c: usize) -> Option<f32> {
        let r = self.raw(i, c)?;
        let n = self.normalized;
        Some(match (self.comp, r) {
            (5126, [a, b, cc, d]) => f32::from_le_bytes([*a, *b, *cc, *d]),
            (5120, [a]) => {
                let v = f32::from(*a as i8);
                if n { (v / 127.0).max(-1.0) } else { v }
            }
            (5121, [a]) => {
                let v = f32::from(*a);
                if n { v / 255.0 } else { v }
            }
            (5122, [a, b]) => {
                let v = f32::from(i16::from_le_bytes([*a, *b]));
                if n { (v / 32767.0).max(-1.0) } else { v }
            }
            (5123, [a, b]) => {
                let v = f32::from(u16::from_le_bytes([*a, *b]));
                if n { v / 65535.0 } else { v }
            }
            (5125, [a, b, cc, d]) => u32::from_le_bytes([*a, *b, *cc, *d]) as f32,
            _ => return None,
        })
    }

    /// Element `i` as an unsigned index (for index accessors).
    pub fn u(&self, i: usize) -> Option<u32> {
        let r = self.raw(i, 0)?;
        match (self.comp, r) {
            (5121, [a]) => Some(u32::from(*a)),
            (5123, [a, b]) => Some(u32::from(u16::from_le_bytes([*a, *b]))),
            (5125, [a, b, c, d]) => Some(u32::from_le_bytes([*a, *b, *c, *d])),
            _ => None,
        }
    }

    pub fn vec3(&self, i: usize) -> Option<[f32; 3]> {
        Some([self.f(i, 0)?, self.f(i, 1)?, self.f(i, 2)?])
    }
}
