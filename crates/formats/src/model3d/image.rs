//! Width and height from the start of a picture (PNG, JPEG, WebP, KTX2), and its MIME type.
//! Only headers are read; pixels are never decoded.

/// `(mime, width, height)` when the bytes start like a known picture; the size may be unknown.
pub fn probe(b: &[u8]) -> Option<(&'static str, Option<(u32, u32)>)> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        let dims = (b.get(12..16) == Some(b"IHDR")).then(|| (be32(b, 16), be32(b, 20))).and_then(|(w, h)| Some((w?, h?)));
        return Some(("image/png", dims));
    }
    if b.starts_with(&[0xff, 0xd8]) {
        return Some(("image/jpeg", jpeg(b)));
    }
    if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") {
        return Some(("image/webp", webp(b)));
    }
    if b.starts_with(b"\xabKTX 20\xbb\r\n\x1a\n") {
        let dims = le32(b, 20).zip(le32(b, 24));
        return Some(("image/ktx2", dims));
    }
    None
}

fn be16(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at + 2)?;
    Some(u32::from(u16::from_be_bytes([*s.first()?, *s.get(1)?])))
}
fn be32(b: &[u8], at: usize) -> Option<u32> {
    let s: [u8; 4] = b.get(at..at + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(s))
}
fn le32(b: &[u8], at: usize) -> Option<u32> {
    let s: [u8; 4] = b.get(at..at + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(s))
}
fn le16(b: &[u8], at: usize) -> Option<u32> {
    let s: [u8; 2] = b.get(at..at + 2)?.try_into().ok()?;
    Some(u32::from(u16::from_le_bytes(s)))
}

/// Walk JPEG markers to the first start-of-frame.
fn jpeg(b: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2usize;
    for _ in 0..4096 {
        while b.get(i) == Some(&0xff) && b.get(i + 1) == Some(&0xff) {
            i += 1;
        }
        if b.get(i) != Some(&0xff) {
            return None;
        }
        let marker = *b.get(i + 1)?;
        if (0xd0..=0xd9).contains(&marker) || marker == 0x01 {
            i += 2;
            continue;
        }
        let seg = be16(b, i + 2)? as usize;
        let sof = matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc);
        if sof {
            let h = be16(b, i + 5)?;
            let w = be16(b, i + 7)?;
            return Some((w, h));
        }
        if seg < 2 {
            return None;
        }
        i = i.checked_add(2 + seg)?;
    }
    None
}

fn webp(b: &[u8]) -> Option<(u32, u32)> {
    match b.get(12..16)? {
        b"VP8 " => Some((le16(b, 26)? & 0x3fff, le16(b, 28)? & 0x3fff)),
        b"VP8L" => {
            let v = le32(b, 21)?;
            Some(((v & 0x3fff) + 1, ((v >> 14) & 0x3fff) + 1))
        }
        b"VP8X" => {
            let w = u32::from(*b.get(24)?) | u32::from(*b.get(25)?) << 8 | u32::from(*b.get(26)?) << 16;
            let h = u32::from(*b.get(27)?) | u32::from(*b.get(28)?) << 8 | u32::from(*b.get(29)?) << 16;
            Some((w + 1, h + 1))
        }
        _ => None,
    }
}
