//! Model data from files: a JSON object for `--model`, and
//! CSV records for `--each`, mapped onto the model contract as the
//! session's producer would send it. Binding names are hashed as the
//! document hashes them (`model::key`), so no schema is needed.
//!
//! | Source | Maps to |
//! |---|---|
//! | JSON number (an integer) | `model.int`, and its decimal text as `model.text` |
//! | JSON string | `model.text` |
//! | JSON `true` / `false` | `model.int` 1 / 0 |
//! | JSON `null` | nothing |
//! | JSON array of objects | a list: one record each, its members' values in order as the record's text fields |
//! | JSON array of arrays or scalars | a list: an array's elements as fields; a scalar as field 0 |
//! | CSV row | one snapshot: each header name a `model.text` of the row's cell |
//!
//! What the model cannot hold is refused, never truncated: a value or
//! field past its text bound, more values, lists, records or fields than
//! the profile's model holds (`model.rs`, Bounds), a non-integer number, a
//! nested object. The refusal names the key and the bound.

use super::model::{self, Model, ITEM_TEXT, MAX_FIELDS, MAX_ITEMS, VALUE_TEXT};

/// Why data was refused: a message and the key (or the byte offset) it is
/// about.
#[derive(Clone, Copy)]
pub struct Refusal {
    pub msg: &'static [u8],
    /// The offending key's bytes in the source, or the offset of the
    /// malformed byte (`at`).
    pub key: (usize, usize),
    pub at: usize,
}

const NO_KEY: (usize, usize) = (0, 0);

fn refuse(msg: &'static [u8], key: (usize, usize), at: usize) -> Refusal {
    Refusal { msg, key, at }
}

/// A JSON reader over `src`, decoding one string at a time into `buf`.
struct Json<'a> {
    src: &'a [u8],
    i: usize,
}

/// A decoded string's longest form: the longest text the model holds, plus
/// room to tell that one is longer.
const STR_MAX: usize = 256;

impl<'a> Json<'a> {
    fn ws(&mut self) {
        while self.i < self.src.len() && matches!(self.src[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.src.get(self.i).copied()
    }

    fn eat(&mut self, c: u8) -> Result<(), Refusal> {
        if self.peek() == Some(c) {
            self.i += 1;
            Ok(())
        } else {
            Err(refuse(b"malformed JSON", NO_KEY, self.i))
        }
    }

    /// A string at the cursor, decoded into `out`; its length, or more
    /// than `out` holds when it is longer (its tail dropped). Returns the
    /// raw span too (without quotes), for naming a key.
    fn string(&mut self, out: &mut [u8; STR_MAX]) -> Result<(usize, (usize, usize)), Refusal> {
        self.eat(b'"')?;
        let start = self.i;
        let mut n = 0usize;
        let mut put = |n: &mut usize, b: u8| {
            if *n < STR_MAX {
                out[*n] = b;
            }
            *n += 1;
        };
        loop {
            let Some(&c) = self.src.get(self.i) else {
                return Err(refuse(
                    b"malformed JSON: a string does not end",
                    NO_KEY,
                    start,
                ));
            };
            self.i += 1;
            match c {
                b'"' => return Ok((n, (start, self.i - 1 - start))),
                b'\\' => {
                    let Some(&e) = self.src.get(self.i) else {
                        return Err(refuse(b"malformed JSON", NO_KEY, self.i));
                    };
                    self.i += 1;
                    match e {
                        b'"' | b'\\' | b'/' => put(&mut n, e),
                        b'b' => put(&mut n, 8),
                        b'f' => put(&mut n, 12),
                        b'n' => put(&mut n, b'\n'),
                        b'r' => put(&mut n, b'\r'),
                        b't' => put(&mut n, b'\t'),
                        b'u' => {
                            let mut cp = self.hex4()?;
                            if (0xD800..0xDC00).contains(&cp) {
                                // A surrogate pair.
                                if self.src.get(self.i).copied() != Some(b'\\')
                                    || self.src.get(self.i + 1).copied() != Some(b'u')
                                {
                                    return Err(refuse(
                                        b"malformed JSON: a lone surrogate",
                                        NO_KEY,
                                        self.i,
                                    ));
                                }
                                self.i += 2;
                                let lo = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&lo) {
                                    return Err(refuse(
                                        b"malformed JSON: a lone surrogate",
                                        NO_KEY,
                                        self.i,
                                    ));
                                }
                                cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                            } else if (0xDC00..0xE000).contains(&cp) {
                                return Err(refuse(
                                    b"malformed JSON: a lone surrogate",
                                    NO_KEY,
                                    self.i,
                                ));
                            }
                            let mut u = [0u8; 4];
                            for &b in utf8(cp, &mut u) {
                                put(&mut n, b);
                            }
                        }
                        _ => {
                            return Err(refuse(
                                b"malformed JSON: an unknown escape",
                                NO_KEY,
                                self.i - 1,
                            ))
                        }
                    }
                }
                0..=0x1F => {
                    return Err(refuse(
                        b"malformed JSON: a control character in a string",
                        NO_KEY,
                        self.i - 1,
                    ))
                }
                _ => put(&mut n, c),
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, Refusal> {
        let mut v = 0u32;
        for _ in 0..4 {
            let Some(&c) = self.src.get(self.i) else {
                return Err(refuse(b"malformed JSON", NO_KEY, self.i));
            };
            let d = match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                b'A'..=b'F' => c - b'A' + 10,
                _ => return Err(refuse(b"malformed JSON: a bad \\u escape", NO_KEY, self.i)),
            };
            v = v * 16 + d as u32;
            self.i += 1;
        }
        Ok(v)
    }

    /// A number at the cursor: an integer that fits `i32`, else refused.
    fn int(&mut self, key: (usize, usize)) -> Result<i32, Refusal> {
        self.ws();
        let start = self.i;
        let neg = self.src.get(self.i).copied() == Some(b'-');
        if neg {
            self.i += 1;
        }
        let mut v: i64 = 0;
        let mut digits = 0;
        while let Some(&c) = self.src.get(self.i) {
            if !c.is_ascii_digit() {
                break;
            }
            v = v * 10 + (c - b'0') as i64;
            if v > i32::MAX as i64 + 1 {
                return Err(refuse(
                    b"a number past what `model.int` holds (i32)",
                    key,
                    start,
                ));
            }
            digits += 1;
            self.i += 1;
        }
        if digits == 0 {
            return Err(refuse(
                b"malformed JSON: a value Prism does not read",
                key,
                start,
            ));
        }
        if matches!(self.src.get(self.i), Some(b'.' | b'e' | b'E')) {
            return Err(refuse(
                b"a number that is not an integer (`model.int` holds integers)",
                key,
                start,
            ));
        }
        let v = if neg { -v } else { v };
        if v > i32::MAX as i64 {
            return Err(refuse(
                b"a number past what `model.int` holds (i32)",
                key,
                start,
            ));
        }
        Ok(v as i32)
    }

    fn word(&mut self, w: &[u8]) -> bool {
        self.ws();
        if self.src[self.i..].starts_with(w) {
            self.i += w.len();
            true
        } else {
            false
        }
    }
}

/// `cp` as UTF-8, in `u`.
fn utf8(cp: u32, u: &mut [u8; 4]) -> &[u8] {
    if cp < 0x80 {
        u[0] = cp as u8;
        &u[..1]
    } else if cp < 0x800 {
        u[0] = 0xC0 | (cp >> 6) as u8;
        u[1] = 0x80 | (cp & 0x3F) as u8;
        &u[..2]
    } else if cp < 0x10000 {
        u[0] = 0xE0 | (cp >> 12) as u8;
        u[1] = 0x80 | ((cp >> 6) & 0x3F) as u8;
        u[2] = 0x80 | (cp & 0x3F) as u8;
        &u[..3]
    } else {
        u[0] = 0xF0 | (cp >> 18) as u8;
        u[1] = 0x80 | ((cp >> 12) & 0x3F) as u8;
        u[2] = 0x80 | ((cp >> 6) & 0x3F) as u8;
        u[3] = 0x80 | (cp & 0x3F) as u8;
        &u[..4]
    }
}

/// The decimal text of `v`, in `out`.
pub fn decimal(v: i32, out: &mut [u8; 12]) -> &[u8] {
    let mut n = 12;
    let neg = v < 0;
    let mut u = (v as i64).unsigned_abs();
    loop {
        n -= 1;
        out[n] = b'0' + (u % 10) as u8;
        u /= 10;
        if u == 0 {
            break;
        }
    }
    if neg {
        n -= 1;
        out[n] = b'-';
    }
    &out[n..]
}

/// Was a write dropped for want of room? Then refuse, naming `key`.
fn held(md: &Model, key: (usize, usize), at: usize) -> Result<(), Refusal> {
    if md.overflowed {
        Err(refuse(
            b"more values, lists, records or fields than the model holds (model.rs, Bounds)",
            key,
            at,
        ))
    } else {
        Ok(())
    }
}

/// Apply the JSON object `src` to `md`.
pub fn apply_json(src: &[u8], md: &mut Model) -> Result<(), Refusal> {
    let mut j = Json { src, i: 0 };
    // A UTF-8 byte order mark is not JSON's, but is common in files.
    if src.starts_with(&[0xEF, 0xBB, 0xBF]) {
        j.i = 3;
    }
    let mut name = [0u8; STR_MAX];
    let mut text = [0u8; STR_MAX];
    j.eat(b'{')?;
    if j.peek() == Some(b'}') {
        j.i += 1;
        return trailing(&mut j);
    }
    loop {
        let at = j.i;
        let (nl, key) = j.string(&mut name)?;
        if nl > STR_MAX {
            return Err(refuse(b"a key longer than Prism reads", key, at));
        }
        let k = model::key(&name[..nl]);
        j.eat(b':')?;
        let vat = j.i;
        match j.peek() {
            Some(b'"') => {
                let (n, _) = j.string(&mut text)?;
                if n > VALUE_TEXT {
                    return Err(refuse(
                        b"a text longer than the model holds (VALUE_TEXT)",
                        key,
                        vat,
                    ));
                }
                md.set_text(k, &text[..n]);
            }
            Some(b'[') => list(&mut j, md, k, key)?,
            Some(b'{') => {
                return Err(refuse(
                    b"a nested object (the model holds values and lists of records)",
                    key,
                    vat,
                ))
            }
            _ if j.word(b"true") => md.set_int(k, 1),
            _ if j.word(b"false") => md.set_int(k, 0),
            _ if j.word(b"null") => {}
            _ => {
                let v = j.int(key)?;
                md.set_int(k, v);
                let mut d = [0u8; 12];
                md.set_text(k, decimal(v, &mut d));
            }
        }
        held(md, key, vat)?;
        match j.peek() {
            Some(b',') => j.i += 1,
            Some(b'}') => {
                j.i += 1;
                return trailing(&mut j);
            }
            _ => return Err(refuse(b"malformed JSON", NO_KEY, j.i)),
        }
    }
}

fn trailing(j: &mut Json) -> Result<(), Refusal> {
    match j.peek() {
        None => Ok(()),
        Some(_) => Err(refuse(
            b"malformed JSON: text after the object",
            NO_KEY,
            j.i,
        )),
    }
}

/// A JSON array as list `k`: one record per element.
fn list(j: &mut Json, md: &mut Model, k: u32, key: (usize, usize)) -> Result<(), Refusal> {
    j.eat(b'[')?;
    let mut index = 0usize;
    md.set_count(k, 0);
    if j.peek() == Some(b']') {
        j.i += 1;
        // An empty list is still a list.
        md.set_count(k, 0);
        return held(md, key, j.i);
    }
    loop {
        if index >= MAX_ITEMS {
            return Err(refuse(
                b"a list longer than the model holds (MAX_ITEMS)",
                key,
                j.i,
            ));
        }
        match j.peek() {
            Some(b'{') => {
                j.i += 1;
                let mut field = 0usize;
                if j.peek() == Some(b'}') {
                    j.i += 1;
                    md.set_count(k, index + 1);
                } else {
                    loop {
                        let mut name = [0u8; STR_MAX];
                        j.string(&mut name)?;
                        j.eat(b':')?;
                        record_field(j, md, k, index, field, key)?;
                        field += 1;
                        match j.peek() {
                            Some(b',') => j.i += 1,
                            Some(b'}') => {
                                j.i += 1;
                                break;
                            }
                            _ => return Err(refuse(b"malformed JSON", NO_KEY, j.i)),
                        }
                    }
                }
            }
            Some(b'[') => {
                j.i += 1;
                let mut field = 0usize;
                if j.peek() == Some(b']') {
                    j.i += 1;
                    md.set_count(k, index + 1);
                } else {
                    loop {
                        record_field(j, md, k, index, field, key)?;
                        field += 1;
                        match j.peek() {
                            Some(b',') => j.i += 1,
                            Some(b']') => {
                                j.i += 1;
                                break;
                            }
                            _ => return Err(refuse(b"malformed JSON", NO_KEY, j.i)),
                        }
                    }
                }
            }
            _ => record_field(j, md, k, index, 0, key)?,
        }
        held(md, key, j.i)?;
        index += 1;
        match j.peek() {
            Some(b',') => j.i += 1,
            Some(b']') => {
                j.i += 1;
                return Ok(());
            }
            _ => return Err(refuse(b"malformed JSON", NO_KEY, j.i)),
        }
    }
}

/// One scalar as field `field` of record `index` of list `k`.
fn record_field(
    j: &mut Json,
    md: &mut Model,
    k: u32,
    index: usize,
    field: usize,
    key: (usize, usize),
) -> Result<(), Refusal> {
    if field >= MAX_FIELDS {
        return Err(refuse(
            b"a record with more fields than the model holds (MAX_FIELDS)",
            key,
            j.i,
        ));
    }
    let at = j.i;
    let mut text = [0u8; STR_MAX];
    let mut d = [0u8; 12];
    let v: &[u8] = if j.peek() == Some(b'"') {
        let (n, _) = j.string(&mut text)?;
        if n > ITEM_TEXT {
            return Err(refuse(
                b"a field longer than the model holds (ITEM_TEXT)",
                key,
                at,
            ));
        }
        &text[..n]
    } else if matches!(j.peek(), Some(b'[' | b'{')) {
        return Err(refuse(
            b"a nested value in a record (a record's fields are text)",
            key,
            at,
        ));
    } else if j.word(b"true") {
        b"true"
    } else if j.word(b"false") {
        b"false"
    } else if j.word(b"null") {
        b""
    } else {
        let v = j.int(key)?;
        decimal(v, &mut d)
    };
    md.set_item(k, index, field, v);
    Ok(())
}

/// CSV (RFC 4180): fields split by commas, quoted fields with `""` for a
/// quote, rows ended by LF or CRLF. Calls `f` with each field of the row
/// starting at `*at` (its column and decoded bytes), and moves `*at` past
/// the row; returns the number of fields, 0 at the end of the input.
pub fn csv_row(
    src: &[u8],
    at: &mut usize,
    mut f: impl FnMut(usize, &[u8]) -> Result<(), Refusal>,
) -> Result<usize, Refusal> {
    let mut i = *at;
    // Blank lines (a trailing newline included) are not rows.
    while i < src.len() && matches!(src[i], b'\n' | b'\r') {
        i += 1;
    }
    if i >= src.len() {
        *at = i;
        return Ok(0);
    }
    let mut col = 0usize;
    let mut buf = [0u8; STR_MAX];
    loop {
        let mut n = 0usize;
        let start = i;
        if src.get(i).copied() == Some(b'"') {
            i += 1;
            loop {
                match src.get(i) {
                    None => {
                        return Err(refuse(
                            b"malformed CSV: a quoted field does not end",
                            NO_KEY,
                            start,
                        ))
                    }
                    Some(b'"') if src.get(i + 1).copied() == Some(b'"') => {
                        if n < STR_MAX {
                            buf[n] = b'"';
                        }
                        n += 1;
                        i += 2;
                    }
                    Some(b'"') => {
                        i += 1;
                        break;
                    }
                    Some(&c) => {
                        if n < STR_MAX {
                            buf[n] = c;
                        }
                        n += 1;
                        i += 1;
                    }
                }
            }
            if !matches!(src.get(i), None | Some(b',' | b'\n' | b'\r')) {
                return Err(refuse(
                    b"malformed CSV: text after a quoted field",
                    NO_KEY,
                    i,
                ));
            }
        } else {
            while let Some(&c) = src.get(i) {
                if matches!(c, b',' | b'\n' | b'\r') {
                    break;
                }
                if c == b'"' {
                    return Err(refuse(
                        b"malformed CSV: a quote inside an unquoted field",
                        NO_KEY,
                        i,
                    ));
                }
                if n < STR_MAX {
                    buf[n] = c;
                }
                n += 1;
                i += 1;
            }
        }
        if n > STR_MAX {
            return Err(refuse(
                b"a CSV field longer than Prism reads",
                (start, n.min(32)),
                start,
            ));
        }
        f(col, &buf[..n])?;
        col += 1;
        match src.get(i) {
            Some(b',') => i += 1,
            Some(b'\r') => {
                i += 1;
                if src.get(i).copied() == Some(b'\n') {
                    i += 1;
                }
                break;
            }
            Some(b'\n') => {
                i += 1;
                break;
            }
            _ => break,
        }
    }
    *at = i;
    Ok(col)
}

/// The column names of a CSV file: the header row's fields, as spans of
/// `names` (start, length), at most `MAX_COLUMNS`.
pub const MAX_COLUMNS: usize = 32;

pub struct Header {
    pub names: [u8; 1024],
    pub span: [(u16, u16); MAX_COLUMNS],
    pub count: usize,
}

impl Default for Header {
    fn default() -> Header {
        Header::new()
    }
}

impl Header {
    pub const fn new() -> Header {
        Header {
            names: [0; 1024],
            span: [(0, 0); MAX_COLUMNS],
            count: 0,
        }
    }

    pub fn name(&self, col: usize) -> &[u8] {
        let (s, n) = self.span[col];
        &self.names[s as usize..(s + n) as usize]
    }

    /// Read the header row at `*at`.
    pub fn read(&mut self, src: &[u8], at: &mut usize) -> Result<(), Refusal> {
        self.count = 0;
        let mut used = 0usize;
        let n = csv_row(src, at, |col, b| {
            if col >= MAX_COLUMNS || used + b.len() > self.names.len() {
                return Err(refuse(
                    b"a CSV header with more columns than Prism reads (32)",
                    NO_KEY,
                    0,
                ));
            }
            if b.is_empty() {
                return Err(refuse(b"a CSV header with an empty column name", NO_KEY, 0));
            }
            self.names[used..used + b.len()].copy_from_slice(b);
            self.span[col] = (used as u16, b.len() as u16);
            used += b.len();
            Ok(())
        })?;
        if n == 0 {
            return Err(refuse(b"a CSV file with no header row", NO_KEY, 0));
        }
        self.count = n;
        Ok(())
    }
}

/// Apply one CSV row at `*at` to `md`: each cell the text of its column's
/// name. Returns false at the end of the input.
pub fn apply_row(src: &[u8], at: &mut usize, h: &Header, md: &mut Model) -> Result<bool, Refusal> {
    let row_at = *at;
    let n = csv_row(src, at, |col, b| {
        if col >= h.count {
            return Err(refuse(
                b"a CSV row with more fields than its header",
                NO_KEY,
                row_at,
            ));
        }
        if b.len() > VALUE_TEXT {
            return Err(refuse(
                b"a CSV field longer than the model holds (VALUE_TEXT)",
                NO_KEY,
                row_at,
            ));
        }
        md.set_text(model::key(h.name(col)), b);
        Ok(())
    })?;
    if n == 0 {
        return Ok(false);
    }
    held(md, NO_KEY, row_at)?;
    Ok(true)
}

/// Count the CSV records after the header at `at`.
pub fn count_rows(src: &[u8], mut at: usize) -> Result<usize, Refusal> {
    let mut n = 0;
    while csv_row(src, &mut at, |_, _| Ok(()))? > 0 {
        n += 1;
    }
    Ok(n)
}

/// The cell of column `name` in the CSV row at `at`, into `out`; its length
/// (0 when the header has no such column).
pub fn cell(src: &[u8], mut at: usize, h: &Header, name: &[u8], out: &mut [u8]) -> usize {
    let Some(want) = (0..h.count).find(|&c| h.name(c) == name) else {
        return 0;
    };
    let mut len = 0;
    let _ = csv_row(src, &mut at, |col, b| {
        if col == want {
            len = b.len().min(out.len());
            out[..len].copy_from_slice(&b[..len]);
        }
        Ok(())
    });
    len
}
