//! Deterministic CBOR (RFC 8949 §4.2.1 core deterministic encoding) for the subset the ledger
//! uses: unsigned/negative integers, byte strings, text strings, arrays, maps.
//!
//! Encoder: shortest-form argument encoding, definite lengths only, map keys sorted by their
//! encoded bytes. Decoder: strict — rejects non-shortest heads, indefinite lengths, unsorted or
//! duplicate map keys, tags, floats, simple values and trailing bytes, so every value has
//! exactly one accepted encoding.

/// A CBOR data item (subset).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    /// Major type 0.
    Uint(u64),
    /// Major type 1: value is `-1 - n`.
    Nint(u64),
    /// Major type 2.
    Bytes(Vec<u8>),
    /// Major type 3.
    Text(String),
    /// Major type 4.
    Array(Vec<Value>),
    /// Major type 5, keys sorted by encoded bytes.
    Map(Vec<(Value, Value)>),
}

impl Value {
    /// Signed integer.
    pub fn int(i: i64) -> Self {
        if i >= 0 {
            Value::Uint(i as u64)
        } else {
            // -1 - n = i  =>  n = -1 - i, which is non-negative and fits in u64.
            Value::Nint((-1 - i) as u64)
        }
    }
}

/// Write a shortest-form head (major type + argument).
pub fn head(out: &mut Vec<u8>, major: u8, arg: u64) {
    let m = major << 5;
    if arg < 24 {
        out.push(m | arg as u8);
    } else if arg <= u8::MAX as u64 {
        out.extend_from_slice(&[m | 24, arg as u8]);
    } else if arg <= u16::MAX as u64 {
        out.push(m | 25);
        out.extend_from_slice(&(arg as u16).to_be_bytes());
    } else if arg <= u32::MAX as u64 {
        out.push(m | 26);
        out.extend_from_slice(&(arg as u32).to_be_bytes());
    } else {
        out.push(m | 27);
        out.extend_from_slice(&arg.to_be_bytes());
    }
}

/// Append the deterministic encoding of `v` to `out`.
pub fn encode_into(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Uint(n) => head(out, 0, *n),
        Value::Nint(n) => head(out, 1, *n),
        Value::Bytes(b) => {
            head(out, 2, b.len() as u64);
            out.extend_from_slice(b);
        }
        Value::Text(s) => {
            head(out, 3, s.len() as u64);
            out.extend_from_slice(s.as_bytes());
        }
        Value::Array(items) => {
            head(out, 4, items.len() as u64);
            for i in items {
                encode_into(i, out);
            }
        }
        Value::Map(pairs) => {
            let mut enc: Vec<(Vec<u8>, &Value)> = pairs
                .iter()
                .map(|(k, v)| {
                    let mut kb = Vec::new();
                    encode_into(k, &mut kb);
                    (kb, v)
                })
                .collect();
            enc.sort_by(|a, b| a.0.cmp(&b.0));
            head(out, 5, enc.len() as u64);
            for (kb, v) in enc {
                out.extend_from_slice(&kb);
                encode_into(v, out);
            }
        }
    }
}

/// Deterministic encoding of `v`.
pub fn encode(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    encode_into(v, &mut out);
    out
}

/// Decoding failure (with byte offset).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("CBOR {what} at byte {at}")]
pub struct DecodeError {
    /// Byte offset of the problem.
    pub at: usize,
    /// What went wrong.
    pub what: &'static str,
}

const MAX_DEPTH: usize = 8;

/// Strict decoder over a byte slice.
pub struct Decoder<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Decoder<'a> {
    /// New decoder.
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// Current offset.
    pub fn position(&self) -> usize {
        self.pos
    }

    /// True when all input is consumed.
    pub fn is_empty(&self) -> bool {
        self.pos >= self.buf.len()
    }

    fn err(&self, what: &'static str) -> DecodeError {
        DecodeError { at: self.pos, what }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|e| *e <= self.buf.len())
            .ok_or_else(|| self.err("truncated input"))?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn head(&mut self) -> Result<(u8, u64), DecodeError> {
        let start = self.pos;
        let b = self.take(1)?[0];
        let (major, info) = (b >> 5, b & 0x1f);
        if major >= 6 {
            return Err(DecodeError {
                at: start,
                what: "unsupported major type (tag/float/simple)",
            });
        }
        let arg = match info {
            0..=23 => info as u64,
            24 => self.take(1)?[0] as u64,
            25 => u16::from_be_bytes([self.take(1)?[0], self.take(1)?[0]]) as u64,
            26 => {
                let s = self.take(4)?;
                u32::from_be_bytes([s[0], s[1], s[2], s[3]]) as u64
            }
            27 => {
                let s = self.take(8)?;
                u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
            }
            _ => {
                return Err(DecodeError {
                    at: start,
                    what: "indefinite length or reserved argument",
                })
            }
        };
        let shortest = match info {
            24 => arg >= 24,
            25 => arg > u8::MAX as u64,
            26 => arg > u16::MAX as u64,
            27 => arg > u32::MAX as u64,
            _ => true,
        };
        if !shortest {
            return Err(DecodeError {
                at: start,
                what: "non-shortest argument encoding",
            });
        }
        Ok((major, arg))
    }

    fn len(&self, arg: u64) -> Result<usize, DecodeError> {
        usize::try_from(arg)
            .ok()
            .filter(|n| *n <= self.buf.len() - self.pos.min(self.buf.len()))
            .ok_or_else(|| self.err("length exceeds input"))
    }

    /// Decode one data item.
    pub fn value(&mut self) -> Result<Value, DecodeError> {
        self.value_at(0)
    }

    fn value_at(&mut self, depth: usize) -> Result<Value, DecodeError> {
        if depth > MAX_DEPTH {
            return Err(self.err("nesting too deep"));
        }
        let start = self.pos;
        let (major, arg) = self.head()?;
        Ok(match major {
            0 => Value::Uint(arg),
            1 => Value::Nint(arg),
            2 => {
                let n = self.len(arg)?;
                Value::Bytes(self.take(n)?.to_vec())
            }
            3 => {
                let n = self.len(arg)?;
                let s = self.take(n)?;
                Value::Text(String::from_utf8(s.to_vec()).map_err(|_| DecodeError {
                    at: start,
                    what: "invalid UTF-8",
                })?)
            }
            4 => {
                let n = self.len(arg)?;
                let mut items = Vec::with_capacity(n.min(1024));
                for _ in 0..n {
                    items.push(self.value_at(depth + 1)?);
                }
                Value::Array(items)
            }
            5 => {
                let n = self.len(arg)?;
                let mut pairs = Vec::with_capacity(n.min(64));
                let mut prev_key: Option<&[u8]> = None;
                for _ in 0..n {
                    let ks = self.pos;
                    let k = self.value_at(depth + 1)?;
                    let kb = &self.buf[ks..self.pos];
                    if prev_key.is_some_and(|p| p >= kb) {
                        return Err(DecodeError {
                            at: ks,
                            what: "map keys not in canonical order",
                        });
                    }
                    prev_key = Some(kb);
                    let v = self.value_at(depth + 1)?;
                    pairs.push((k, v));
                }
                Value::Map(pairs)
            }
            _ => {
                return Err(DecodeError {
                    at: start,
                    what: "unsupported major type (tag/float/simple)",
                })
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn rfc8949_appendix_a_vectors() {
        let cases: [(Value, &str); 12] = [
            (Value::Uint(0), "00"),
            (Value::Uint(23), "17"),
            (Value::Uint(24), "1818"),
            (Value::Uint(1000), "1903e8"),
            (Value::Uint(1_000_000), "1a000f4240"),
            (Value::Uint(1_000_000_000_000), "1b000000e8d4a51000"),
            (Value::int(-1), "20"),
            (Value::int(-1000), "3903e7"),
            (Value::Bytes(vec![1, 2, 3, 4]), "4401020304"),
            (Value::Text("IETF".into()), "6449455446"),
            (
                Value::Array(vec![Value::Uint(1), Value::Uint(2), Value::Uint(3)]),
                "83010203",
            ),
            (
                Value::Map(vec![
                    (Value::Uint(1), Value::Uint(2)),
                    (Value::Uint(3), Value::Uint(4)),
                ]),
                "a201020304",
            ),
        ];
        for (v, want) in cases {
            let enc = encode(&v);
            assert_eq!(hex(&enc), want);
            let mut d = Decoder::new(&enc);
            assert_eq!(d.value().expect("decode"), v);
            assert!(d.is_empty());
        }
    }

    #[test]
    fn map_keys_are_sorted_on_encode() {
        let v = Value::Map(vec![
            (Value::Uint(3), Value::Uint(4)),
            (Value::Uint(1), Value::Uint(2)),
        ]);
        assert_eq!(hex(&encode(&v)), "a201020304");
    }

    #[test]
    fn i64_extremes() {
        for i in [i64::MIN, -1, 0, i64::MAX] {
            let enc = encode(&Value::int(i));
            let v = Decoder::new(&enc).value().expect("decode");
            assert_eq!(v, Value::int(i));
        }
    }

    #[test]
    fn strictness() {
        let bad: [(&[u8], &str); 7] = [
            (&[0x18, 0x05], "non-shortest argument encoding"),
            (&[0x19, 0x00, 0xff], "non-shortest argument encoding"),
            (&[0x5f], "indefinite length or reserved argument"),
            (
                &[0xa2, 0x03, 0x00, 0x01, 0x00],
                "map keys not in canonical order",
            ),
            (
                &[0xa2, 0x01, 0x00, 0x01, 0x00],
                "map keys not in canonical order",
            ),
            (
                &[0xf9, 0x00, 0x00],
                "unsupported major type (tag/float/simple)",
            ),
            (&[0x44, 0x01], "length exceeds input"),
        ];
        for (b, what) in bad {
            assert_eq!(
                Decoder::new(b).value().expect_err("must reject").what,
                what,
                "{b:02x?}"
            );
        }
        assert!(
            Decoder::new(&[0x62, 0xff, 0xfe]).value().is_err(),
            "invalid utf-8"
        );
        assert!(Decoder::new(&[]).value().is_err());
    }
}
