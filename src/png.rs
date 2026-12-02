//! Minimal pure-Rust PNG encoder (zero dependencies).
//!
//! Supports truecolor RGB (8-bit) with real DEFLATE compression using greedy
//! LZ77 + fixed Huffman codes, so output is small even for large flat maps.

/// CRC-32 (IEEE) used by PNG chunks.
fn crc32(data: &[u8]) -> u32 {
    let mut c: u32 = 0xFFFF_FFFF;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

/// Adler-32 checksum used by the zlib wrapper.
fn adler32(data: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &x in data {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// Bit writer for DEFLATE: extra bits/headers are LSB-first, Huffman codes
/// are written MSB-first (we reverse the code before writing).
struct BitWriter {
    out: Vec<u8>,
    cur: u8,
    n: u32,
}

impl BitWriter {
    fn new() -> Self { Self { out: vec![], cur: 0, n: 0 } }

    fn put(&mut self, val: u32, bits: u32) {
        for i in 0..bits {
            self.cur |= (((val >> i) & 1) as u8) << self.n;
            self.n += 1;
            if self.n == 8 {
                self.out.push(self.cur);
                self.cur = 0;
                self.n = 0;
            }
        }
    }

    /// Write a Huffman code of `bits` bits, canonical (MSB-first) form.
    fn put_huff(&mut self, code: u16, bits: u32) {
        for i in (0..bits).rev() {
            self.put(((code >> i) & 1) as u32, 1);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.n > 0 { self.out.push(self.cur); }
        self.out
    }
}

// Fixed-Huffman literal/length code for a byte value.
fn lit_code(sym: u16) -> (u16, u32) {
    match sym {
        0..=143 => (0x30 + sym, 8),
        144..=255 => (0x190 + sym - 144, 9),
        256 => (0, 7),
        257..=279 => (sym - 256, 7),
        280..=287 => (192 + sym - 280, 8),
        _ => (0, 7),
    }
}

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27,
    31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258,
];
const LEN_EXTRA: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2,
    2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129,
    193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6,
    6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13,
];

fn len_code(len: usize) -> (u16, u32, u32) {
    let mut i = 0;
    while i < 28 && LEN_BASE[i + 1] as usize <= len { i += 1; }
    (257 + i as u16, (len - LEN_BASE[i] as usize) as u32, LEN_EXTRA[i])
}

fn dist_code(dist: usize) -> (u16, u16, u32) {
    let mut i = 0;
    while i < 29 && DIST_BASE[i + 1] as usize <= dist { i += 1; }
    (i as u16, dist as u16 - DIST_BASE[i], DIST_EXTRA[i])
}

/// Greedy LZ77 with a 3-byte hash chain, emitting fixed-Huffman symbols.
fn deflate_fixed(data: &[u8]) -> Vec<u8> {
    let mut w = BitWriter::new();
    // BFINAL=1, BTYPE=01 (fixed Huffman)
    w.put(1, 1);
    w.put(1, 2);

    const HASH_BITS: usize = 15;
    const HASH_SIZE: usize = 1 << HASH_BITS;
    const NONE: usize = usize::MAX;
    let mut head = vec![NONE; HASH_SIZE];
    let mut prev = vec![NONE; data.len()];

    let mut i = 0usize;
    while i < data.len() {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;
        if i + 2 < data.len() {
            let key = ((data[i] as usize) * 65536 + (data[i + 1] as usize) * 256 + data[i + 2] as usize)
                & (HASH_SIZE - 1);
            let mut cand = head[key];
            let mut count = 0;
            while cand != NONE && count < 128 {
                let p = cand;
                let dist = i - p;
                if dist > 32768 { break; }
                let max_len = (data.len() - i).min(258).min(dist);
                let mut l = 0;
                while l < max_len && data[p + l] == data[i + l] { l += 1; }
                if l > best_len {
                    best_len = l;
                    best_dist = dist;
                    if l >= 258 { break; }
                }
                cand = prev[p];
                count += 1;
            }
            prev[i] = head[key];
            head[key] = i;
        }

        if best_len >= 3 {
            let (lc, lx, le) = len_code(best_len);
            let (hc, hx, he) = dist_code(best_dist);
            let (code, bits) = lit_code(lc);
            w.put_huff(code, bits);
            w.put(lx, le);
            w.put_huff(hc, 5); // fixed distance codes are 5 bits
            w.put(hx as u32, he);
            i += best_len;
        } else {
            let (code, bits) = lit_code(data[i] as u16);
            w.put_huff(code, bits);
            i += 1;
        }
    }
    let (code, bits) = lit_code(256); // end of block
    w.put_huff(code, bits);
    w.finish()
}

fn zlib_wrap(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01]; // CMF, FLG (fast compression)
    out.extend_from_slice(&deflate_fixed(data));
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let mut c = Vec::with_capacity(4 + data.len());
    c.extend_from_slice(tag);
    c.extend_from_slice(data);
    out.extend_from_slice(&crc32(&c).to_be_bytes());
}

/// Encode raw RGB rows (width*height*3 bytes) into a PNG byte buffer.
pub fn encode_png(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    let stride = width as usize * 3;
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    for y in 0..height as usize {
        raw.push(0); // filter: None
        raw.extend_from_slice(&rgb[y * stride..(y + 1) * stride]);
    }
    let mut out = Vec::new();
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // bit depth 8, color type 2 (RGB)
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &zlib_wrap(&raw));
    chunk(&mut out, b"IEND", &[]);
    out
}
