//! GIF-flavoured LZW (the classic Unix `compress` hashing scheme), minimum code size 8, codes up to 12 bits,
//! hash table of 5003 entries, data sub-blocks of at most 254 bytes. Port of `LzwEncoder` in `GifEncoder.cs`.

const BITS: u32 = 12;
const HSIZE: usize = 5003;
const MAX_MAX_CODE: i32 = 1 << BITS;
/// `8 - number of doublings needed to take HSIZE to 65536` (= 4), as in the original.
const HSHIFT: u32 = 4;

pub(crate) struct LzwEncoder {
    htab: Vec<i32>,
    codetab: Vec<u16>,
    accum: [u8; 256],
    a_count: usize,
    n_bits: u32,
    max_code: i32,
    free_ent: i32,
    init_bits: u32,
    clear_code: i32,
    eof_code: i32,
    cur_accum: u32,
    cur_bits: u32,
    clear_flag: bool,
}

const fn max_code(n_bits: u32) -> i32 {
    (1 << n_bits) - 1
}

impl LzwEncoder {
    pub(crate) fn new() -> Self {
        LzwEncoder {
            htab: vec![-1; HSIZE],
            codetab: vec![0; HSIZE],
            accum: [0; 256],
            a_count: 0,
            n_bits: 0,
            max_code: 0,
            free_ent: 0,
            init_bits: 0,
            clear_code: 0,
            eof_code: 0,
            cur_accum: 0,
            cur_bits: 0,
            clear_flag: false,
        }
    }

    /// Appends the minimum-code-size byte, the LZW data sub-blocks and the block terminator to `out`.
    /// `pixels` must be non-empty and every value must be below `1 << min_code_size`.
    pub(crate) fn encode(&mut self, out: &mut Vec<u8>, pixels: &[u8], min_code_size: u8) {
        debug_assert!(!pixels.is_empty());
        out.push(min_code_size);
        self.cur_accum = 0;
        self.cur_bits = 0;
        self.a_count = 0;
        self.init_bits = u32::from(min_code_size) + 1;
        self.clear_flag = false;
        self.n_bits = self.init_bits;
        self.max_code = max_code(self.n_bits);
        self.clear_code = 1 << min_code_size;
        self.eof_code = self.clear_code + 1;
        self.free_ent = self.clear_code + 2;

        self.htab.fill(-1);
        self.output(out, self.clear_code);

        let mut ent = i32::from(pixels[0]);
        for &px in &pixels[1..] {
            let c = i32::from(px);
            let fcode = (c << BITS) + ent;
            let mut i = ((c << HSHIFT) ^ ent) as usize;
            if self.htab[i] == fcode {
                ent = i32::from(self.codetab[i]);
                continue;
            }
            if self.htab[i] >= 0 {
                let disp = if i == 0 { 1 } else { HSIZE - i };
                let mut found = false;
                loop {
                    i = if i >= disp { i - disp } else { i + HSIZE - disp };
                    if self.htab[i] == fcode {
                        ent = i32::from(self.codetab[i]);
                        found = true;
                        break;
                    }
                    if self.htab[i] < 0 {
                        break;
                    }
                }
                if found {
                    continue;
                }
            }
            self.output(out, ent);
            ent = c;
            if self.free_ent < MAX_MAX_CODE {
                self.codetab[i] = self.free_ent as u16;
                self.free_ent += 1;
                self.htab[i] = fcode;
            } else {
                self.htab.fill(-1);
                self.free_ent = self.clear_code + 2;
                self.clear_flag = true;
                self.output(out, self.clear_code);
            }
        }
        self.output(out, ent);
        self.output(out, self.eof_code);
        out.push(0);
    }

    fn output(&mut self, out: &mut Vec<u8>, code: i32) {
        self.cur_accum &= (1u32 << self.cur_bits) - 1;
        self.cur_accum =
            if self.cur_bits > 0 { self.cur_accum | ((code as u32) << self.cur_bits) } else { code as u32 };
        self.cur_bits += self.n_bits;
        while self.cur_bits >= 8 {
            self.add(out, self.cur_accum as u8);
            self.cur_accum >>= 8;
            self.cur_bits -= 8;
        }
        if self.free_ent > self.max_code || self.clear_flag {
            if self.clear_flag {
                self.n_bits = self.init_bits;
                self.max_code = max_code(self.n_bits);
                self.clear_flag = false;
            } else {
                self.n_bits += 1;
                self.max_code = if self.n_bits == BITS { MAX_MAX_CODE } else { max_code(self.n_bits) };
            }
        }
        if code == self.eof_code {
            while self.cur_bits > 0 {
                self.add(out, self.cur_accum as u8);
                self.cur_accum >>= 8;
                self.cur_bits = self.cur_bits.saturating_sub(8);
            }
            self.flush(out);
        }
    }

    #[inline]
    fn add(&mut self, out: &mut Vec<u8>, b: u8) {
        self.accum[self.a_count] = b;
        self.a_count += 1;
        if self.a_count >= 254 {
            self.flush(out);
        }
    }

    fn flush(&mut self, out: &mut Vec<u8>) {
        if self.a_count == 0 {
            return;
        }
        out.push(self.a_count as u8);
        out.extend_from_slice(&self.accum[..self.a_count]);
        self.a_count = 0;
    }
}
