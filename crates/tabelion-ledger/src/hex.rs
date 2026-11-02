//! Lowercase hex, strict decoding.

/// Encode as lowercase hex.
pub fn encode(b: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push(H[(x >> 4) as usize] as char);
        s.push(H[(x & 0x0f) as usize] as char);
    }
    s
}

/// Decode lowercase hex into exactly `N` bytes. Uppercase is rejected (one spelling only).
pub fn decode_array<const N: usize>(s: &str) -> Option<[u8; N]> {
    let b = s.as_bytes();
    if b.len() != N * 2 {
        return None;
    }
    let nib = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let mut out = [0u8; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = (nib(b[2 * i])? << 4) | nib(b[2 * i + 1])?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn roundtrip_and_strictness() {
        assert_eq!(super::encode(&[0x0f, 0xa0]), "0fa0");
        assert_eq!(super::decode_array::<2>("0fa0"), Some([0x0f, 0xa0]));
        assert_eq!(super::decode_array::<2>("0FA0"), None);
        assert_eq!(super::decode_array::<2>("0fa"), None);
        assert_eq!(super::decode_array::<2>("0fzz"), None);
    }
}
