//! Decoding webcam snapshots: JPEG (ITU T.81: baseline and progressive) and
//! PNG (ISO 15948), into RGBA pixels.

use cr30_core::deflate::inflate;

/// The most pixels a picture may have: far beyond any webcam.
const MAX_PIXELS: usize = 40_000_000;

pub(crate) struct Picture {
    pub width: usize,
    pub height: usize,
    /// Rows from the top, four bytes per pixel.
    pub rgba: Vec<u8>,
}

type Result<T> = std::result::Result<T, &'static str>;

pub(crate) fn decode(data: &[u8]) -> Result<Picture> {
    if data.starts_with(&[0xFF, 0xD8]) {
        jpeg(data)
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(data)
    } else {
        Err("not a JPEG or PNG picture")
    }
}

fn check_size(width: usize, height: usize) -> Result<()> {
    match width.checked_mul(height) {
        Some(n) if n > 0 && n <= MAX_PIXELS => Ok(()),
        _ => Err("the picture's size is zero or far too large"),
    }
}

// ---------------------------------------------------------------- JPEG

/// Where each coefficient, in the order stored, sits in the 8×8 block.
const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55,
    62, 63,
];

/// Looks up the next 16 bits: (symbol, code length).
struct Huffman(Vec<(u8, u8)>);

impl Huffman {
    /// From the number of codes of each length 1..=16 and their symbols.
    fn new(counts: &[u8], symbols: &[u8]) -> Result<Huffman> {
        let mut table = vec![(0u8, 0u8); 1 << 16];
        let (mut code, mut next) = (0usize, symbols.iter());
        for (i, &count) in counts.iter().enumerate() {
            let length = i + 1;
            for _ in 0..count {
                let &symbol = next.next().ok_or("bad Huffman table")?;
                if code >= 1 << length {
                    return Err("bad Huffman table");
                }
                let from = code << (16 - length);
                table[from..from + (1 << (16 - length))].fill((symbol, length as u8));
                code += 1;
            }
            code <<= 1;
        }
        Ok(Huffman(table))
    }
}

/// The tables of T.81 Annex K, which motion-JPEG cameras leave out.
fn standard_tables() -> Result<[[Option<Huffman>; 4]; 2]> {
    let dc_symbols: Vec<u8> = (0..12).collect();
    let dc_luma = Huffman::new(&[0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0], &dc_symbols)?;
    let dc_chroma = Huffman::new(&[0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0], &dc_symbols)?;
    const AC_LUMA: [u8; 162] = [
        0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14,
        0x32, 0x81, 0x91, 0xA1, 0x08, 0x23, 0x42, 0xB1, 0xC1, 0x15, 0x52, 0xD1, 0xF0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09,
        0x0A, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A,
        0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x63, 0x64, 0x65,
        0x66, 0x67, 0x68, 0x69, 0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88,
        0x89, 0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9,
        0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xC2, 0xC3, 0xC4, 0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xCA,
        0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xE1, 0xE2, 0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA,
        0xF1, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9, 0xFA,
    ];
    const AC_CHROMA: [u8; 162] = [
        0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13, 0x22, 0x32,
        0x81, 0x08, 0x14, 0x42, 0x91, 0xA1, 0xB1, 0xC1, 0x09, 0x23, 0x33, 0x52, 0xF0, 0x15, 0x62, 0x72, 0xD1, 0x0A, 0x16,
        0x24, 0x34, 0xE1, 0x25, 0xF1, 0x17, 0x18, 0x19, 0x1A, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x35, 0x36, 0x37, 0x38, 0x39,
        0x3A, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x63, 0x64,
        0x65, 0x66, 0x67, 0x68, 0x69, 0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x82, 0x83, 0x84, 0x85, 0x86,
        0x87, 0x88, 0x89, 0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7,
        0xA8, 0xA9, 0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xC2, 0xC3, 0xC4, 0xC5, 0xC6, 0xC7, 0xC8,
        0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xE2, 0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9,
        0xEA, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9, 0xFA,
    ];
    let ac_luma = Huffman::new(&[0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7D], &AC_LUMA)?;
    let ac_chroma = Huffman::new(&[0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77], &AC_CHROMA)?;
    Ok([[Some(dc_luma), Some(dc_chroma), None, None], [Some(ac_luma), Some(ac_chroma), None, None]])
}

/// The bits of a scan. A marker ends it; past the end it reads as zeros.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    held: u32,
    count: u32,
    /// Zero bytes made up past the end.
    padding: usize,
}

impl Bits<'_> {
    fn fill(&mut self) {
        while self.count <= 24 {
            let byte = match self.data.get(self.at..) {
                Some([0xFF, 0x00, ..]) => {
                    self.at += 2;
                    0xFF
                }
                Some([b, ..]) if *b != 0xFF => {
                    self.at += 1;
                    *b
                }
                _ => {
                    self.padding += 1;
                    0
                }
            };
            self.held |= u32::from(byte) << (24 - self.count);
            self.count += 8;
        }
    }

    fn drop(&mut self, n: u32) {
        self.held <<= n;
        self.count -= n;
    }

    fn take(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        self.fill();
        let v = self.held >> (32 - n);
        self.drop(n);
        v
    }

    fn symbol(&mut self, table: &Huffman) -> Result<u8> {
        self.fill();
        let (symbol, length) = table.0[(self.held >> 16) as usize];
        if length == 0 {
            return Err("bad Huffman code");
        }
        self.drop(length.into());
        Ok(symbol)
    }

    /// An `n`-bit magnitude: the top half of the range is positive.
    fn signed(&mut self, n: u32) -> i32 {
        if n == 0 {
            return 0;
        }
        let v = self.take(n) as i32;
        if v < 1 << (n - 1) {
            v - (1 << n) + 1
        } else {
            v
        }
    }

    /// Step over a restart marker, dropping the bits before it.
    fn restart(&mut self) {
        (self.held, self.count) = (0, 0);
        while let Some(rest) = self.data.get(self.at..).filter(|r| r.len() >= 2) {
            if rest[0] == 0xFF && (0xD0..=0xD7).contains(&rest[1]) {
                self.at += 2;
                return;
            }
            if rest[0] == 0xFF && rest[1] != 0x00 && rest[1] != 0xFF {
                return;
            }
            self.at += 1;
        }
    }
}

struct Component {
    id: u8,
    /// Sampling factors: blocks per unit, across and down.
    h: usize,
    v: usize,
    quantizer: usize,
    /// Blocks stored, across and down: enough for whole units.
    wide: usize,
    high: usize,
    /// Blocks that carry picture, which is what a scan of one component walks.
    used_wide: usize,
    used_high: usize,
    blocks: Vec<[i16; 64]>,
    last_dc: i32,
}

struct Frame {
    width: usize,
    height: usize,
    progressive: bool,
    components: Vec<Component>,
    h_max: usize,
    v_max: usize,
}

struct Scan {
    /// (component, DC table, AC table)
    parts: Vec<(usize, usize, usize)>,
    start: usize,
    end: usize,
    /// Progressive: the bit already sent (0 the first time) and the one sent now.
    high: u32,
    low: u32,
}

fn frame(body: &[u8], progressive: bool) -> Result<Frame> {
    let [depth, h1, h0, w1, w0, count, rest @ ..] = body else { return Err("short frame header") };
    if *depth != 8 {
        return Err("only 8-bit pictures are supported");
    }
    let height = usize::from(u16::from_be_bytes([*h1, *h0]));
    let width = usize::from(u16::from_be_bytes([*w1, *w0]));
    check_size(width, height)?;
    let count = usize::from(*count);
    if !(count == 1 || count == 3) || rest.len() < count * 3 {
        return Err("only gray and three-colour pictures are supported");
    }
    let mut components: Vec<Component> = rest
        .chunks(3)
        .take(count)
        .map(|c| {
            let (h, v) = (usize::from(c[1] >> 4), usize::from(c[1] & 15));
            if !(1..=4).contains(&h) || !(1..=4).contains(&v) || c[2] > 3 {
                return Err("bad component");
            }
            Ok(Component { id: c[0], h, v, quantizer: c[2].into(), wide: 0, high: 0, used_wide: 0, used_high: 0, blocks: Vec::new(), last_dc: 0 })
        })
        .collect::<Result<_>>()?;
    // Sampling factors mean nothing with one component.
    if count == 1 {
        (components[0].h, components[0].v) = (1, 1);
    }
    let h_max = components.iter().map(|c| c.h).max().unwrap_or(1);
    let v_max = components.iter().map(|c| c.v).max().unwrap_or(1);
    let (units_wide, units_high) = (width.div_ceil(8 * h_max), height.div_ceil(8 * v_max));
    for c in &mut components {
        (c.wide, c.high) = (units_wide * c.h, units_high * c.v);
        c.used_wide = (width * c.h).div_ceil(h_max).div_ceil(8);
        c.used_high = (height * c.v).div_ceil(v_max).div_ceil(8);
        c.blocks = vec![[0; 64]; c.wide * c.high];
    }
    Ok(Frame { width, height, progressive, components, h_max, v_max })
}

fn scan_header(body: &[u8], f: &Frame) -> Result<Scan> {
    let count = usize::from(*body.first().ok_or("short scan header")?);
    if count < 1 || count > f.components.len() || body.len() < 1 + count * 2 + 3 {
        return Err("bad scan header");
    }
    let parts = body[1..]
        .chunks(2)
        .take(count)
        .map(|p| {
            let index = f.components.iter().position(|c| c.id == p[0]).ok_or("scan of an unknown component")?;
            let (dc, ac) = (usize::from(p[1] >> 4), usize::from(p[1] & 15));
            if dc > 3 || ac > 3 {
                return Err("bad table number");
            }
            Ok((index, dc, ac))
        })
        .collect::<Result<Vec<_>>>()?;
    let tail = &body[1 + count * 2..];
    let mut scan = Scan { parts, start: tail[0].into(), end: tail[1].into(), high: u32::from(tail[2] >> 4), low: u32::from(tail[2] & 15) };
    if !f.progressive {
        (scan.start, scan.end, scan.high, scan.low) = (0, 63, 0, 0);
    } else if scan.end > 63 || scan.start > scan.end || (scan.start == 0) != (scan.end == 0) || scan.low > 13 || (scan.start > 0 && count > 1) {
        return Err("bad progressive scan");
    }
    Ok(scan)
}

/// One block of a sequential scan: all 64 coefficients.
fn sequential(bits: &mut Bits, block: &mut [i16; 64], dc: &Huffman, ac: &Huffman, last_dc: &mut i32) -> Result<()> {
    let size = bits.symbol(dc)?;
    if size > 15 {
        return Err("bad coefficient");
    }
    *last_dc = last_dc.wrapping_add(bits.signed(size.into()));
    block[0] = *last_dc as i16;
    let mut k = 1;
    while k < 64 {
        let symbol = bits.symbol(ac)?;
        let (run, size) = (usize::from(symbol >> 4), u32::from(symbol & 15));
        if size == 0 {
            if run != 15 {
                break;
            }
            k += 16;
            continue;
        }
        k += run;
        if k > 63 {
            return Err("coefficient past the block");
        }
        block[ZIGZAG[k]] = bits.signed(size) as i16;
        k += 1;
    }
    Ok(())
}

/// A later progressive pass adds one bit to a coefficient already non-zero.
fn refine(bits: &mut Bits, value: &mut i16, bit: i16) {
    if bits.take(1) == 1 && *value & bit == 0 {
        *value = value.wrapping_add(if *value > 0 { bit } else { -bit });
    }
}

/// One block of a progressive AC scan (T.81 G.1.2). `run` counts blocks
/// still to be passed over because they end here.
fn progressive_ac(bits: &mut Bits, block: &mut [i16; 64], scan: &Scan, ac: &Huffman, run: &mut u32) -> Result<()> {
    let bit = 1i16 << scan.low;
    let mut k = scan.start;
    if *run == 0 {
        while k <= scan.end {
            let symbol = bits.symbol(ac)?;
            let (mut zeros, size) = (symbol >> 4, symbol & 15);
            let mut new = 0;
            if size == 0 {
                if zeros != 15 {
                    *run = (1 << zeros) + bits.take(zeros.into());
                    break;
                }
            } else if scan.high == 0 {
                new = (bits.signed(size.into()) as i16).wrapping_mul(bit);
            } else {
                if size != 1 {
                    return Err("bad refinement");
                }
                new = if bits.take(1) == 1 { bit } else { -bit };
            }
            // Skip `zeros` empty places, refining the others passed over.
            while k <= scan.end {
                let value = &mut block[ZIGZAG[k]];
                if *value != 0 {
                    if scan.high != 0 {
                        refine(bits, value, bit);
                    }
                } else if zeros == 0 {
                    break;
                } else {
                    zeros -= 1;
                }
                k += 1;
            }
            if new != 0 {
                if k > scan.end {
                    return Err("coefficient past the band");
                }
                block[ZIGZAG[k]] = new;
            }
            k += 1;
        }
    }
    if *run > 0 {
        if scan.high != 0 {
            for k in k..=scan.end {
                let value = &mut block[ZIGZAG[k]];
                if *value != 0 {
                    refine(bits, value, bit);
                }
            }
        }
        *run -= 1;
    }
    Ok(())
}

/// Read the coded data after a scan header; returns where it stopped.
fn decode_scan(data: &[u8], at: usize, f: &mut Frame, scan: &Scan, tables: &[[Option<Huffman>; 4]; 2], restart: usize) -> Result<usize> {
    let mut bits = Bits { data, at, held: 0, count: 0, padding: 0 };
    let table = |class: usize, n: usize| tables[class][n].as_ref().ok_or("a Huffman table is missing");
    for &(c, ..) in &scan.parts {
        f.components[c].last_dc = 0;
    }
    let alone = scan.parts.len() == 1;
    let (across, down) = if alone {
        let c = &f.components[scan.parts[0].0];
        (c.used_wide, c.used_high)
    } else {
        (f.components[0].wide / f.components[0].h, f.components[0].high / f.components[0].v)
    };
    let mut run = 0;
    let mut done = 0;
    for y in 0..down {
        for x in 0..across {
            if restart > 0 && done > 0 && done % restart == 0 {
                bits.restart();
                run = 0;
                for &(c, ..) in &scan.parts {
                    f.components[c].last_dc = 0;
                }
            }
            done += 1;
            // Data this far past the end isn't a slightly clipped file.
            if bits.padding > 4096 {
                return Err("the picture is cut short");
            }
            for &(c, dc, ac) in &scan.parts {
                let progressive = f.progressive;
                let comp = &mut f.components[c];
                let (h, v) = if alone { (1, 1) } else { (comp.h, comp.v) };
                for j in 0..v {
                    for i in 0..h {
                        let at = (y * v + j) * comp.wide + x * h + i;
                        let block = &mut comp.blocks[at];
                        if !progressive {
                            sequential(&mut bits, block, table(0, dc)?, table(1, ac)?, &mut comp.last_dc)?;
                        } else if scan.start > 0 {
                            progressive_ac(&mut bits, block, scan, table(1, ac)?, &mut run)?;
                        } else if scan.high == 0 {
                            let size = bits.symbol(table(0, dc)?)?;
                            if size > 15 {
                                return Err("bad coefficient");
                            }
                            comp.last_dc = comp.last_dc.wrapping_add(bits.signed(size.into()));
                            block[0] = (comp.last_dc << scan.low) as i16;
                        } else if bits.take(1) == 1 {
                            block[0] |= 1 << scan.low;
                        }
                    }
                }
            }
        }
    }
    Ok(bits.at)
}

/// The inverse cosine transform of one block, into an 8×8 patch of `plane`.
fn inverse_dct(coefficients: &[i16; 64], quantizer: &[u16; 64], basis: &[[f32; 8]; 8], plane: &mut [u8], at: usize, stride: usize) {
    let mut f = [0f32; 64];
    for i in 0..64 {
        f[i] = f32::from(coefficients[i]) * f32::from(quantizer[i]);
    }
    // A block with only its average is one flat shade: most of a calm picture.
    if f[1..].iter().all(|&c| c == 0.0) {
        let shade = (f[0] * basis[0][0] * basis[0][0] + 128.5).clamp(0.0, 255.0) as u8;
        for y in 0..8 {
            plane[at + y * stride..at + y * stride + 8].fill(shade);
        }
        return;
    }
    // Rows of frequencies to rows of samples, then the same down the columns.
    let mut mid = [0f32; 64];
    for v in 0..8 {
        let row = &f[v * 8..v * 8 + 8];
        if row[1..].iter().all(|&c| c == 0.0) {
            mid[v * 8..v * 8 + 8].fill(row[0] * basis[0][0]);
            continue;
        }
        for x in 0..8 {
            mid[v * 8 + x] = (0..8).map(|u| row[u] * basis[x][u]).sum();
        }
    }
    for x in 0..8 {
        for y in 0..8 {
            let sample: f32 = (0..8).map(|v| mid[v * 8 + x] * basis[y][v]).sum();
            plane[at + y * stride + x] = (sample + 128.5).clamp(0.0, 255.0) as u8;
        }
    }
}

/// For each output position along one direction: the two samples around it
/// and how much of the second to take, in 256ths.
fn upsampling(length: usize, factor: usize, max: usize, samples: usize) -> Vec<(usize, usize, u32)> {
    (0..length)
        .map(|i| {
            // Pixel centres line up: (i + ½) · factor/max − ½.
            let at = (((2 * i + 1) * factor) as f32 / (2 * max) as f32 - 0.5).max(0.0);
            let first = (at as usize).min(samples - 1);
            (first, (first + 1).min(samples - 1), ((at - first as f32).clamp(0.0, 1.0) * 256.0) as u32)
        })
        .collect()
}

fn jpeg(data: &[u8]) -> Result<Picture> {
    let mut quantizers = [[1u16; 64]; 4];
    let mut tables = standard_tables()?;
    let mut picture: Option<Frame> = None;
    let mut restart = 0;
    let mut rgb = false;
    let mut scans = 0;
    let mut at = 2;
    loop {
        // The next marker, past any fill bytes or leftovers of a scan.
        while at + 1 < data.len() && (data[at] != 0xFF || matches!(data[at + 1], 0x00 | 0xFF | 0xD0..=0xD7)) {
            at += 1;
        }
        let Some(&marker) = data.get(at + 1) else { break };
        at += 2;
        if marker == 0xD9 {
            break;
        }
        if marker == 0x01 || marker == 0xD8 {
            continue;
        }
        let length = data.get(at..at + 2).map(|b| usize::from(u16::from_be_bytes([b[0], b[1]]))).ok_or("cut short")?;
        let body = data.get(at + 2..at + length.max(2)).ok_or("cut short")?;
        at += length.max(2);
        match marker {
            0xC0..=0xC2 => {
                if picture.is_some() {
                    return Err("two frames");
                }
                picture = Some(frame(body, marker == 0xC2)?);
            }
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return Err("this kind of JPEG isn't supported"),
            0xC4 => {
                let mut rest = body;
                while rest.len() >= 17 {
                    let (class, number) = (usize::from(rest[0] >> 4), usize::from(rest[0] & 15));
                    let count: usize = rest[1..17].iter().map(|&n| usize::from(n)).sum();
                    if class > 1 || number > 3 || rest.len() < 17 + count {
                        return Err("bad Huffman table");
                    }
                    tables[class][number] = Some(Huffman::new(&rest[1..17], &rest[17..17 + count])?);
                    rest = &rest[17 + count..];
                }
            }
            0xDB => {
                let mut rest = body;
                while let Some((&head, tail)) = rest.split_first() {
                    let (wide, number) = (head >> 4 == 1, usize::from(head & 15));
                    let size = if wide { 128 } else { 64 };
                    if number > 3 || tail.len() < size {
                        return Err("bad quantization table");
                    }
                    for k in 0..64 {
                        quantizers[number][ZIGZAG[k]] =
                            if wide { u16::from_be_bytes([tail[2 * k], tail[2 * k + 1]]) } else { tail[k].into() };
                    }
                    rest = &tail[size..];
                }
            }
            0xDD => restart = body.get(..2).map_or(0, |b| usize::from(u16::from_be_bytes([b[0], b[1]]))),
            // Adobe's marker says when three components are plain RGB.
            0xEE if body.starts_with(b"Adobe") && body.len() >= 12 => rgb = body[11] == 0,
            0xDA => {
                let f = picture.as_mut().ok_or("a scan before the frame")?;
                let scan = scan_header(body, f)?;
                scans += 1;
                if scans > 100 {
                    return Err("far too many scans");
                }
                at = decode_scan(data, at, f, &scan, &tables, restart)?;
            }
            _ => {}
        }
    }
    let f = picture.filter(|_| scans > 0).ok_or("no picture in the file")?;

    // basis[x][u]: the share of frequency u in sample x.
    let mut basis = [[0f32; 8]; 8];
    for (x, row) in basis.iter_mut().enumerate() {
        for (u, b) in row.iter_mut().enumerate() {
            let scale = if u == 0 { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 };
            *b = 0.5 * scale * (((2 * x + 1) * u) as f32 * std::f32::consts::PI / 16.0).cos();
        }
    }
    let planes: Vec<Vec<u8>> = f
        .components
        .iter()
        .map(|c| {
            let stride = c.wide * 8;
            let mut plane = vec![0u8; stride * c.high * 8];
            for (i, block) in c.blocks.iter().enumerate() {
                let at = (i / c.wide) * 8 * stride + (i % c.wide) * 8;
                inverse_dct(block, &quantizers[c.quantizer], &basis, &mut plane, at, stride);
            }
            plane
        })
        .collect();

    // Each component stretched back to the picture's size, a row at a time.
    let maps: Vec<_> = f
        .components
        .iter()
        .map(|c| {
            let (wide, high) = ((f.width * c.h).div_ceil(f.h_max), (f.height * c.v).div_ceil(f.v_max));
            (upsampling(f.width, c.h, f.h_max, wide), upsampling(f.height, c.v, f.v_max, high))
        })
        .collect();
    let mut rows = vec![vec![0u8; f.width]; planes.len()];
    let mut rgba = Vec::with_capacity(f.width * f.height * 4);
    for y in 0..f.height {
        for (((row, plane), c), (across, down)) in rows.iter_mut().zip(&planes).zip(&f.components).zip(&maps) {
            let (y0, y1, fy) = down[y];
            let stride = c.wide * 8;
            let (top, bottom) = (&plane[y0 * stride..], &plane[y1 * stride..]);
            for (out, &(x0, x1, fx)) in row.iter_mut().zip(across) {
                let a = u32::from(top[x0]) * (256 - fx) + u32::from(top[x1]) * fx;
                let b = u32::from(bottom[x0]) * (256 - fx) + u32::from(bottom[x1]) * fx;
                *out = ((a * (256 - fy) + b * fy + 32768) >> 16) as u8;
            }
        }
        for x in 0..f.width {
            let pixel = match rows.as_slice() {
                [gray] => [gray[x]; 3],
                [r, g, b] if rgb => [r[x], g[x], b[x]],
                [luma, cb, cr] => {
                    // JFIF's YCbCr, in 65536ths.
                    let l = (i32::from(luma[x]) << 16) + 32768;
                    let (b, r) = (i32::from(cb[x]) - 128, i32::from(cr[x]) - 128);
                    [l + 91881 * r, l - 22554 * b - 46802 * r, l + 116130 * b].map(|v| (v >> 16).clamp(0, 255) as u8)
                }
                _ => unreachable!("one or three components"),
            };
            rgba.extend([pixel[0], pixel[1], pixel[2], 255]);
        }
    }
    Ok(Picture { width: f.width, height: f.height, rgba })
}

// ---------------------------------------------------------------- PNG

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    // 5552 bytes is as far as the sums can run before they overflow.
    for chunk in data.chunks(5552) {
        for &byte in chunk {
            a += u32::from(byte);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    b << 16 | a
}

/// The interlacing passes of Adam7: first column, first row, and the steps.
const ADAM7: [(usize, usize, usize, usize); 7] =
    [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)];

/// Undo one row's filter, given the row above.
fn unfilter(filter: u8, row: &mut [u8], above: &[u8], step: usize) -> Result<()> {
    for i in 0..row.len() {
        let left = if i >= step { row[i - step] } else { 0 };
        let up = above[i];
        let corner = if i >= step { above[i - step] } else { 0 };
        let add = match filter {
            0 => 0,
            1 => left,
            2 => up,
            3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
            4 => {
                // Whichever neighbour is closest to left + up − corner.
                let p = i16::from(left) + i16::from(up) - i16::from(corner);
                let (a, b, c) = ((p - i16::from(left)).abs(), (p - i16::from(up)).abs(), (p - i16::from(corner)).abs());
                if a <= b && a <= c {
                    left
                } else if b <= c {
                    up
                } else {
                    corner
                }
            }
            _ => return Err("unknown PNG filter"),
        };
        row[i] = row[i].wrapping_add(add);
    }
    Ok(())
}

fn png(data: &[u8]) -> Result<Picture> {
    let mut at = 8;
    let (mut header, mut palette, mut transparency, mut packed) = (None, Vec::new(), Vec::new(), Vec::new());
    while let Some(start) = data.get(at..at + 8) {
        let length = u32::from_be_bytes([start[0], start[1], start[2], start[3]]) as usize;
        let body = data.get(at + 8..at.saturating_add(8).saturating_add(length)).ok_or("cut short")?;
        match &start[4..8] {
            b"IHDR" if length == 13 => header = Some(body),
            b"PLTE" => palette = body.to_vec(),
            b"tRNS" => transparency = body.to_vec(),
            b"IDAT" => packed.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        at += 12 + length;
    }
    let h = header.ok_or("no PNG header")?;
    let width = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as usize;
    let height = u32::from_be_bytes([h[4], h[5], h[6], h[7]]) as usize;
    check_size(width, height)?;
    let (depth, colour, interlace) = (usize::from(h[8]), h[9], h[12]);
    let channels = match (colour, depth) {
        (0, 1 | 2 | 4 | 8 | 16) | (3, 1 | 2 | 4 | 8) => 1,
        (2, 8 | 16) => 3,
        (4, 8 | 16) => 2,
        (6, 8 | 16) => 4,
        _ => return Err("unknown PNG colour kind"),
    };
    if h[10] != 0 || h[11] != 0 || interlace > 1 {
        return Err("unknown PNG method");
    }
    let row_bytes = |w: usize| (w * channels * depth).div_ceil(8);
    let passes: &[(usize, usize, usize, usize)] = if interlace == 1 { &ADAM7 } else { &[(0, 0, 1, 1)] };
    let size = |&(x0, y0, dx, dy): &(usize, usize, usize, usize)| {
        (width.saturating_sub(x0).div_ceil(dx), height.saturating_sub(y0).div_ceil(dy))
    };
    let total: usize = passes.iter().map(size).filter(|&(w, h)| w > 0 && h > 0).map(|(w, h)| (row_bytes(w) + 1) * h).sum();

    // A zlib stream: two header bytes, deflate, then a checksum.
    if packed.len() < 6 || packed[0] & 15 != 8 || packed[1] & 32 != 0 || (u16::from(packed[0]) << 8 | u16::from(packed[1])) % 31 != 0 {
        return Err("bad PNG data");
    }
    let mut raw = inflate(&packed[2..packed.len() - 4], total)?;
    if raw.len() != total {
        return Err("the picture is cut short");
    }
    if packed[packed.len() - 4..] != adler32(&raw).to_be_bytes() {
        return Err("the PNG is damaged");
    }

    let mut rgba = vec![0u8; width * height * 4];
    let mut from = 0;
    let step = (channels * depth / 8).max(1);
    for pass in passes {
        let (w, rows) = size(pass);
        if w == 0 || rows == 0 {
            continue;
        }
        let bytes = row_bytes(w);
        let mut above = vec![0u8; bytes];
        for r in 0..rows {
            let filter = raw[from];
            let row = &mut raw[from + 1..from + 1 + bytes];
            unfilter(filter, row, &above, step)?;
            above.copy_from_slice(row);
            from += 1 + bytes;
            let y = pass.1 + r * pass.3;
            for i in 0..w {
                // The raw value of sample `n` of pixel `i`.
                let sample = |n: usize| -> u16 {
                    let index = i * channels + n;
                    match depth {
                        16 => u16::from_be_bytes([above[2 * index], above[2 * index + 1]]),
                        8 => above[index].into(),
                        _ => {
                            let bit = index * depth;
                            u16::from(above[bit / 8] >> (8 - depth - bit % 8)) & ((1 << depth) - 1)
                        }
                    }
                };
                let byte = |v: u16| match depth {
                    16 => ((u32::from(v) * 255 + 32767) / 65535) as u8,
                    8 => v as u8,
                    _ => (v * 255 / ((1 << depth) - 1)) as u8,
                };
                // tRNS names one colour as see-through, at full depth.
                let key = |n: usize| transparency.get(2 * n..2 * n + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
                let pixel = match colour {
                    0 => {
                        let v = sample(0);
                        let g = byte(v);
                        [g, g, g, if key(0) == Some(v) { 0 } else { 255 }]
                    }
                    2 => {
                        let v = [sample(0), sample(1), sample(2)];
                        let clear = (0..3).all(|n| key(n) == Some(v[n]));
                        [byte(v[0]), byte(v[1]), byte(v[2]), if clear { 0 } else { 255 }]
                    }
                    3 => {
                        let index = usize::from(sample(0));
                        let c = palette.get(3 * index..3 * index + 3).ok_or("colour missing from the palette")?;
                        [c[0], c[1], c[2], transparency.get(index).copied().unwrap_or(255)]
                    }
                    4 => {
                        let g = byte(sample(0));
                        [g, g, g, byte(sample(1))]
                    }
                    _ => [byte(sample(0)), byte(sample(1)), byte(sample(2)), byte(sample(3))],
                };
                let out = (y * width + pass.0 + i * pass.2) * 4;
                rgba[out..out + 4].copy_from_slice(&pixel);
            }
        }
    }
    Ok(Picture { width, height, rgba })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 16×8 baseline JPEG, red on the left and blue on the right (4:2:0).
    const RED_BLUE_JPEG: &[u8] = include_bytes!("../testdata/red_blue.jpg");
    const RED_BLUE_PROGRESSIVE: &[u8] = include_bytes!("../testdata/red_blue_progressive.jpg");
    /// The same as an interlaced PNG.
    const RED_BLUE_PNG: &[u8] = include_bytes!("../testdata/red_blue.png");

    fn check(data: &[u8]) {
        let p = decode(data).unwrap();
        assert_eq!((p.width, p.height, p.rgba.len()), (32, 16, 32 * 16 * 4));
        let at = |x: usize, y: usize| &p.rgba[(y * 32 + x) * 4..][..4];
        let near = |got: &[u8], want: [u8; 4]| got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 4);
        assert!(near(at(3, 3), [255, 0, 0, 255]), "{:?}", at(3, 3));
        assert!(near(at(28, 12), [0, 0, 255, 255]), "{:?}", at(28, 12));
    }

    #[test]
    fn jpeg_and_png() {
        check(RED_BLUE_JPEG);
        check(RED_BLUE_PROGRESSIVE);
        check(RED_BLUE_PNG);
    }

    #[test]
    fn damaged_pictures_are_errors_never_crashes() {
        let mut x = 0x2545_F491_4F6C_DD1Du64;
        let mut rnd = move |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n as u64) as usize
        };
        for good in [RED_BLUE_JPEG, RED_BLUE_PROGRESSIVE, RED_BLUE_PNG] {
            for cut in 0..good.len() {
                let _ = decode(&good[..cut]);
            }
            for _ in 0..3000 {
                let mut bad = good.to_vec();
                for _ in 0..1 + rnd(4) {
                    let at = rnd(bad.len());
                    bad[at] = rnd(256) as u8;
                }
                // A damaged size may ask for a huge picture: that's refused or
                // decoded, either way without a crash.
                let _ = decode(&bad);
            }
        }
        assert!(decode(b"GIF89a").is_err());
    }
}
