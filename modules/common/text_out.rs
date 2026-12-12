//! A fixed text buffer for probe transcripts.

use super::draw::FX;

/// Appends to a fixed buffer, dropping what does not fit.
pub struct Out<'a> {
    pub buf: &'a mut [u8],
    pub len: usize,
}

impl Out<'_> {
    pub fn bytes(&mut self, b: &[u8]) {
        for &c in b {
            if self.len < self.buf.len() {
                self.buf[self.len] = c;
                self.len += 1;
            }
        }
    }

    pub fn uint(&mut self, v: u32) {
        let mut digits = [0u8; 10];
        let mut n = 0;
        let mut v = v;
        loop {
            digits[n] = b'0' + (v % 10) as u8;
            n += 1;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        while n > 0 {
            n -= 1;
            self.bytes(&digits[n..n + 1]);
        }
    }

    pub fn int(&mut self, v: i32) {
        if v < 0 {
            self.bytes(b"-");
        }
        self.uint(v.unsigned_abs());
    }

    /// An `fx` value as whole pixels, with any remainder as `+n/64`.
    pub fn fx(&mut self, v: i32) {
        if v < 0 {
            self.bytes(b"-");
        }
        let a = v.unsigned_abs();
        self.uint(a / FX as u32);
        let r = a % FX as u32;
        if r != 0 {
            self.bytes(b"+");
            self.uint(r);
            self.bytes(b"/64");
        }
    }
}
