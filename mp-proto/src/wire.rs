//! Byte format of the game's native `Network` module (measured 2026-12-15 with
//! tools/wire_probe.py).
//!
//! Datagram = length prefix + body.
//! - length prefix: number of body bytes; below 128 one byte, else two bytes
//!   `0x80 | n >> 7`, `n & 0x7F` (at most 16383)
//! - body: the values in write order, no padding. Integers little endian, two's
//!   complement; strings UTF-8 with a 0 byte at the end and no length.
//!
//! The game drops datagrams without the length prefix and replies to the sender's
//! address. Over WebSocket (server <-> relay) every binary message is exactly one such
//! datagram, prefix included, so the relay passes bytes through untouched.

use std::fmt;

pub const MAX_BODY: usize = 0x3FFF;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireError(pub String);

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for WireError {}

fn err<T>(text: impl Into<String>) -> Result<T, WireError> {
    Err(WireError(text.into()))
}

/// Complete datagram: length prefix + body.
pub fn frame(body: &[u8]) -> Result<Vec<u8>, WireError> {
    let n = body.len();
    let mut out = Vec::with_capacity(n + 2);
    if n < 0x80 {
        out.push(n as u8);
    } else if n <= MAX_BODY {
        out.push(0x80 | (n >> 7) as u8);
        out.push((n & 0x7F) as u8);
    } else {
        return err(format!("packet body too long ({n} bytes)"));
    }
    out.extend_from_slice(body);
    Ok(out)
}

/// The body of a datagram (checks the length prefix).
pub fn unframe(data: &[u8]) -> Result<&[u8], WireError> {
    if data.is_empty() {
        return err("empty datagram");
    }
    let (n, offset) = if data[0] & 0x80 != 0 {
        if data.len() < 2 {
            return err("truncated length prefix");
        }
        ((((data[0] & 0x7F) as usize) << 7) | data[1] as usize, 2)
    } else {
        (data[0] as usize, 1)
    };
    if data.len() - offset != n {
        return err(format!("length prefix says {n} bytes, datagram has {}", data.len() - offset));
    }
    Ok(&data[offset..])
}

#[derive(Default)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    pub fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    /// UTF-8 + 0 byte; a 0 byte inside the text becomes a space.
    pub fn str(&mut self, v: &str) {
        self.buf.extend(v.bytes().map(|b| if b == 0 { b' ' } else { b }));
        self.buf.push(0);
    }
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }
}

pub struct Reader<'a> {
    body: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(body: &'a [u8]) -> Self {
        Self { body, pos: 0 }
    }
    fn take<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        if self.pos + N > self.body.len() {
            return err("end of packet reached");
        }
        let mut a = [0u8; N];
        a.copy_from_slice(&self.body[self.pos..self.pos + N]);
        self.pos += N;
        Ok(a)
    }
    pub fn u8(&mut self) -> Result<u8, WireError> {
        Ok(self.take::<1>()?[0])
    }
    pub fn u16(&mut self) -> Result<u16, WireError> {
        Ok(u16::from_le_bytes(self.take()?))
    }
    pub fn u32(&mut self) -> Result<u32, WireError> {
        Ok(u32::from_le_bytes(self.take()?))
    }
    pub fn i32(&mut self) -> Result<i32, WireError> {
        Ok(i32::from_le_bytes(self.take()?))
    }
    pub fn str(&mut self) -> Result<String, WireError> {
        let rest = &self.body[self.pos..];
        match rest.iter().position(|&b| b == 0) {
            None => err("unterminated string"),
            Some(end) => {
                let v = String::from_utf8_lossy(&rest[..end]).into_owned();
                self.pos += end + 1;
                Ok(v)
            }
        }
    }
    pub fn remaining(&self) -> usize {
        self.body.len() - self.pos
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing() {
        for n in [0usize, 1, 127, 128, 200, 1000, MAX_BODY] {
            let body = vec![7u8; n];
            let d = frame(&body).unwrap();
            assert_eq!(d.len(), n + if n < 128 { 1 } else { 2 });
            assert_eq!(unframe(&d).unwrap(), &body[..]);
        }
        assert!(frame(&vec![0u8; MAX_BODY + 1]).is_err());
        // measured in the game: 200 bytes -> 0x81 0x48
        assert_eq!(&frame(&[0u8; 200]).unwrap()[..2], &[0x81, 0x48]);
        assert!(unframe(&[3, 1, 2]).is_err());
        assert!(unframe(&[]).is_err());
    }

    #[test]
    fn values() {
        let mut w = Writer::new();
        w.u8(180);
        w.u16(0x1234);
        w.u32(0xDEADBEEF);
        w.i32(-2);
        w.str("Grüße\0x");
        let b = w.into_bytes();
        let mut r = Reader::new(&b);
        assert_eq!(r.u8().unwrap(), 180);
        assert_eq!(r.u16().unwrap(), 0x1234);
        assert_eq!(r.u32().unwrap(), 0xDEADBEEF);
        assert_eq!(r.i32().unwrap(), -2);
        assert_eq!(r.str().unwrap(), "Grüße x");
        assert_eq!(r.remaining(), 0);
        assert!(r.u8().is_err());
    }
}
