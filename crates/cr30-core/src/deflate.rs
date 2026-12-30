//! DEFLATE (RFC 1951), the compression inside a 3MF's zip: both directions.
//!
//! Decompression looks each Huffman code up in one table per block.
//! Compression finds repeats with a hash chain and writes each block with
//! Huffman codes fitted to it.

/// Shortest and longest repeat, and how far back one may reach.
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;
const WINDOW: usize = 32 << 10;
/// Longest Huffman code.
const MAX_BITS: usize = 15;

/// Repeat lengths for symbols 257..=285: first length and extra bits.
const LENGTHS: [(u16, u8); 29] = [
    (3, 0), (4, 0), (5, 0), (6, 0), (7, 0), (8, 0), (9, 0), (10, 0), (11, 1), (13, 1),
    (15, 1), (17, 1), (19, 2), (23, 2), (27, 2), (31, 2), (35, 3), (43, 3), (51, 3), (59, 3),
    (67, 4), (83, 4), (99, 4), (115, 4), (131, 5), (163, 5), (195, 5), (227, 5), (258, 0),
];
/// Distances for symbols 0..=29: first distance and extra bits.
const DISTANCES: [(u16, u8); 30] = [
    (1, 0), (2, 0), (3, 0), (4, 0), (5, 1), (7, 1), (9, 2), (13, 2), (17, 3), (25, 3),
    (33, 4), (49, 4), (65, 5), (97, 5), (129, 6), (193, 6), (257, 7), (385, 7), (513, 8), (769, 8),
    (1025, 9), (1537, 9), (2049, 10), (3073, 10), (4097, 11), (6145, 11), (8193, 12), (12289, 12), (16385, 13), (24577, 13),
];
/// The order code-length code lengths are stored in.
const CODE_LENGTH_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/// Canonical codes for the given code lengths, each already bit-reversed
/// into the order it is read and written.
fn codes(lengths: &[u8]) -> Vec<u16> {
    let mut count = [0u16; MAX_BITS + 1];
    for &l in lengths {
        count[l as usize] += 1;
    }
    count[0] = 0;
    let mut next = [0u16; MAX_BITS + 1];
    let mut code = 0u16;
    for bits in 1..=MAX_BITS {
        code = (code + count[bits - 1]) << 1;
        next[bits] = code;
    }
    lengths
        .iter()
        .map(|&l| {
            if l == 0 {
                return 0;
            }
            let c = next[l as usize];
            next[l as usize] = c.wrapping_add(1);
            c.reverse_bits() >> (16 - l)
        })
        .collect()
}

// ---------------------------------------------------------------- reading

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    held: u64,
    count: u32,
}

impl Bits<'_> {
    fn fill(&mut self) {
        while self.count <= 56 {
            let Some(&b) = self.data.get(self.at) else { break };
            self.held |= u64::from(b) << self.count;
            self.count += 8;
            self.at += 1;
        }
    }

    fn take(&mut self, n: u32) -> Result<u32, &'static str> {
        if self.count < n {
            self.fill();
            if self.count < n {
                return Err("the data ends early");
            }
        }
        let v = (self.held & ((1u64 << n) - 1)) as u32;
        self.held >>= n;
        self.count -= n;
        Ok(v)
    }
}

/// Maps the next `bits` bits to (symbol, code length).
struct Table {
    entries: Vec<(u16, u8)>,
    bits: u32,
}

impl Table {
    fn new(lengths: &[u8]) -> Result<Table, &'static str> {
        let mut count = [0i32; MAX_BITS + 1];
        for &l in lengths {
            count[l as usize] += 1;
        }
        // Lengths must not claim more codes than there are. Fewer is allowed
        // only for a tree of at most one code, as some writers make.
        let mut left = 1i32;
        for bits in 1..=MAX_BITS {
            left = (left << 1) - count[bits];
            if left < 0 {
                return Err("bad Huffman code");
            }
        }
        let used = lengths.len() as i32 - count[0];
        if left > 0 && !(used == 0 || (used == 1 && count[1] == 1)) {
            return Err("incomplete Huffman code");
        }
        let bits = lengths.iter().copied().max().unwrap_or(0).max(1) as u32;
        let mut entries = vec![(0u16, 0u8); 1 << bits];
        for (symbol, (&l, code)) in lengths.iter().zip(codes(lengths)).enumerate() {
            if l > 0 {
                for i in (code as usize..entries.len()).step_by(1 << l) {
                    entries[i] = (symbol as u16, l);
                }
            }
        }
        Ok(Table { entries, bits })
    }

    fn read(&self, b: &mut Bits) -> Result<usize, &'static str> {
        if b.count < self.bits {
            b.fill();
        }
        let (symbol, length) = self.entries[(b.held as usize) & ((1 << self.bits) - 1)];
        if length == 0 {
            return Err("bad Huffman code");
        }
        if u32::from(length) > b.count {
            return Err("the data ends early");
        }
        b.held >>= length;
        b.count -= u32::from(length);
        Ok(symbol as usize)
    }
}

fn fixed_lengths() -> ([u8; 288], [u8; 30]) {
    let mut literals = [8u8; 288];
    literals[144..256].fill(9);
    literals[256..280].fill(7);
    (literals, [5; 30])
}

fn dynamic_tables(b: &mut Bits) -> Result<(Table, Table), &'static str> {
    let literals = b.take(5)? as usize + 257;
    let distances = b.take(5)? as usize + 1;
    let code_lengths = b.take(4)? as usize + 4;
    if literals > 286 || distances > 30 {
        return Err("too many codes");
    }
    let mut lengths = [0u8; 19];
    for &i in &CODE_LENGTH_ORDER[..code_lengths] {
        lengths[i] = b.take(3)? as u8;
    }
    let table = Table::new(&lengths)?;
    let mut all = Vec::with_capacity(literals + distances);
    while all.len() < literals + distances {
        let symbol = table.read(b)?;
        let (value, repeat) = match symbol {
            0..=15 => (symbol as u8, 1),
            16 => (*all.last().ok_or("repeat with nothing before it")?, 3 + b.take(2)?),
            17 => (0, 3 + b.take(3)?),
            _ => (0, 11 + b.take(7)?),
        };
        all.extend(std::iter::repeat_n(value, repeat as usize));
    }
    if all.len() != literals + distances {
        return Err("code lengths run over");
    }
    if all[256] == 0 {
        return Err("no end-of-block code");
    }
    Ok((Table::new(&all[..literals])?, Table::new(&all[literals..])?))
}

/// Decompress `data`, refusing to produce more than `limit` bytes.
pub(crate) fn inflate(data: &[u8], limit: usize) -> Result<Vec<u8>, &'static str> {
    const TOO_BIG: &str = "unpacks to more than is allowed";
    let mut b = Bits { data, at: 0, held: 0, count: 0 };
    let mut out: Vec<u8> = Vec::with_capacity(data.len().saturating_mul(3).min(limit).min(64 << 20));
    loop {
        let last = b.take(1)? == 1;
        match b.take(2)? {
            0 => {
                b.take(b.count % 8)?;
                let length = b.take(16)?;
                if b.take(16)? != !length & 0xFFFF {
                    return Err("bad stored block");
                }
                if length as usize > limit - out.len() {
                    return Err(TOO_BIG);
                }
                // Hand back the bytes read ahead, then copy straight across.
                let at = b.at - (b.count / 8) as usize;
                let block = data.get(at..at + length as usize).ok_or("the data ends early")?;
                out.extend_from_slice(block);
                (b.at, b.held, b.count) = (at + length as usize, 0, 0);
            }
            kind @ (1 | 2) => {
                let (literals, distances) = if kind == 1 {
                    let (l, d) = fixed_lengths();
                    (Table::new(&l)?, Table { entries: Table::new_fixed_distances(&d), bits: 5 })
                } else {
                    dynamic_tables(&mut b)?
                };
                loop {
                    let symbol = literals.read(&mut b)?;
                    if symbol < 256 {
                        if out.len() == limit {
                            return Err(TOO_BIG);
                        }
                        out.push(symbol as u8);
                        continue;
                    }
                    if symbol == 256 {
                        break;
                    }
                    let &(base, extra) = LENGTHS.get(symbol - 257).ok_or("bad length code")?;
                    let length = base as usize + b.take(extra.into())? as usize;
                    let &(base, extra) = DISTANCES.get(distances.read(&mut b)?).ok_or("bad distance code")?;
                    let distance = base as usize + b.take(extra.into())? as usize;
                    if distance > out.len() {
                        return Err("a repeat from before the start");
                    }
                    if length > limit - out.len() {
                        return Err(TOO_BIG);
                    }
                    // A repeat may overlap itself, so copy what exists and go again.
                    let from = out.len() - distance;
                    let mut left = length;
                    while left > 0 {
                        let n = left.min(out.len() - from);
                        out.extend_from_within(from..from + n);
                        left -= n;
                    }
                }
            }
            _ => return Err("unknown block type"),
        }
        if last {
            return Ok(out);
        }
    }
}

impl Table {
    /// The fixed distance code: 30 five-bit codes of the 32 possible.
    fn new_fixed_distances(lengths: &[u8; 30]) -> Vec<(u16, u8)> {
        let mut entries = vec![(0u16, 0u8); 32];
        for (symbol, code) in codes(&[lengths.as_slice(), &[5, 5]].concat()).into_iter().take(30).enumerate() {
            entries[code as usize] = (symbol as u16, 5);
        }
        entries
    }
}

// ---------------------------------------------------------------- writing

#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    held: u64,
    count: u32,
}

impl Output {
    fn put(&mut self, value: u32, bits: u32) {
        self.held |= u64::from(value) << self.count;
        self.count += bits;
        while self.count >= 8 {
            self.bytes.push(self.held as u8);
            self.held >>= 8;
            self.count -= 8;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.count > 0 {
            self.bytes.push(self.held as u8);
        }
        self.bytes
    }
}

/// Code lengths of at most `limit` bits that spend the fewest bits on symbols
/// used `counts` times (package-merge). A lone used symbol gets one bit.
fn fitted_lengths(counts: &[u32], limit: usize) -> Vec<u8> {
    let mut lengths = vec![0u8; counts.len()];
    let mut leaves: Vec<(u64, usize)> = counts.iter().enumerate().filter(|(_, &c)| c > 0).map(|(s, &c)| (c.into(), s)).collect();
    leaves.sort_unstable();
    if leaves.len() < 2 {
        if let Some(&(_, s)) = leaves.first() {
            lengths[s] = 1;
        }
        return lengths;
    }
    // Each item is its weight and the symbols inside it. Pair up the items of
    // one level into packages, and mix them with the leaves for the next.
    let leaf_items: Vec<(u64, Vec<u16>)> = leaves.iter().map(|&(w, s)| (w, vec![s as u16])).collect();
    let mut level = leaf_items.clone();
    for _ in 1..limit {
        let mut packages = level.chunks_exact(2).map(|p| (p[0].0 + p[1].0, [p[0].1.as_slice(), &p[1].1].concat())).peekable();
        let mut leaf = leaf_items.iter().peekable();
        let mut next = Vec::with_capacity(leaf_items.len() * 2);
        loop {
            let take_leaf = match (leaf.peek(), packages.peek()) {
                (Some(l), Some(p)) => l.0 <= p.0,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            next.extend(if take_leaf { leaf.next().cloned() } else { packages.next() });
        }
        level = next;
    }
    // A symbol's length is how many of the cheapest 2n-2 items hold it.
    for (_, symbols) in level.iter().take(2 * leaves.len() - 2) {
        for &s in symbols {
            lengths[s as usize] += 1;
        }
    }
    lengths
}

/// One byte as itself, or a repeat of earlier bytes.
#[derive(Clone, Copy)]
enum Token {
    Byte(u8),
    Repeat { length: u16, distance: u16 },
}

fn length_symbol(length: u16) -> usize {
    LENGTHS.partition_point(|&(base, _)| base <= length) - 1
}

fn distance_symbol(distance: u16) -> usize {
    DISTANCES.partition_point(|&(base, _)| base <= distance) - 1
}

fn write_block(out: &mut Output, tokens: &[Token], last: bool) {
    let mut literal_counts = [0u32; 286];
    let mut distance_counts = [0u32; 30];
    for &t in tokens {
        match t {
            Token::Byte(b) => literal_counts[b as usize] += 1,
            Token::Repeat { length, distance } => {
                literal_counts[257 + length_symbol(length)] += 1;
                distance_counts[distance_symbol(distance)] += 1;
            }
        }
    }
    literal_counts[256] += 1;
    // Readers want a complete literal code: give it a second symbol if alone.
    if literal_counts.iter().filter(|&&c| c > 0).count() < 2 {
        literal_counts[0] += 1;
    }
    let literal_lengths = fitted_lengths(&literal_counts, MAX_BITS);
    let mut distance_lengths = fitted_lengths(&distance_counts, MAX_BITS);
    if distance_lengths.iter().all(|&l| l == 0) {
        distance_lengths[0] = 1;
    }
    let trim = |l: &[u8], min: usize| l.iter().rposition(|&x| x > 0).map_or(min, |i| (i + 1).max(min));
    let (literals, distances) = (trim(&literal_lengths, 257), trim(&distance_lengths, 1));

    // Both sets of lengths, run-length coded: (code, extra bits, how many).
    let all = [&literal_lengths[..literals], &distance_lengths[..distances]].concat();
    let mut packed: Vec<(usize, u32, u32)> = Vec::new();
    let mut i = 0;
    while i < all.len() {
        let value = all[i];
        let mut run = all[i..].iter().take_while(|&&x| x == value).count();
        i += run;
        if value == 0 {
            while run >= 11 {
                let n = run.min(138);
                packed.push((18, n as u32 - 11, 7));
                run -= n;
            }
            if run >= 3 {
                packed.push((17, run as u32 - 3, 3));
                run = 0;
            }
        } else {
            packed.push((value.into(), 0, 0));
            run -= 1;
            while run >= 3 {
                let n = run.min(6);
                packed.push((16, n as u32 - 3, 2));
                run -= n;
            }
        }
        packed.extend(std::iter::repeat_n((value.into(), 0, 0), run));
    }
    let mut length_counts = [0u32; 19];
    for &(code, ..) in &packed {
        length_counts[code] += 1;
    }
    if length_counts.iter().filter(|&&c| c > 0).count() < 2 {
        length_counts[if length_counts[0] == 0 { 0 } else { 1 }] += 1;
    }
    let length_lengths = fitted_lengths(&length_counts, 7);
    let stored = CODE_LENGTH_ORDER.iter().rposition(|&s| length_lengths[s] > 0).map_or(4, |i| (i + 1).max(4));

    out.put(last.into(), 1);
    out.put(2, 2);
    out.put(literals as u32 - 257, 5);
    out.put(distances as u32 - 1, 5);
    out.put(stored as u32 - 4, 4);
    for &s in &CODE_LENGTH_ORDER[..stored] {
        out.put(length_lengths[s].into(), 3);
    }
    let length_codes = codes(&length_lengths);
    for &(code, extra, bits) in &packed {
        out.put(length_codes[code].into(), length_lengths[code].into());
        out.put(extra, bits);
    }

    let (literal_codes, distance_codes) = (codes(&literal_lengths), codes(&distance_lengths));
    let symbol = |out: &mut Output, s: usize| out.put(literal_codes[s].into(), literal_lengths[s].into());
    for &t in tokens {
        match t {
            Token::Byte(b) => symbol(out, b as usize),
            Token::Repeat { length, distance } => {
                let l = length_symbol(length);
                symbol(out, 257 + l);
                out.put((length - LENGTHS[l].0).into(), LENGTHS[l].1.into());
                let d = distance_symbol(distance);
                out.put(distance_codes[d].into(), distance_lengths[d].into());
                out.put((distance - DISTANCES[d].0).into(), DISTANCES[d].1.into());
            }
        }
    }
    symbol(out, 256);
}

/// Compress `data`.
pub(crate) fn deflate(data: &[u8]) -> Vec<u8> {
    /// Symbols per block, so the codes can follow the data as it changes.
    const BLOCK: usize = 32 << 10;
    /// Earlier places tried for a longer repeat, and a length good enough to
    /// stop looking.
    const TRIES: usize = 64;
    const GOOD: usize = 64;
    const NONE: usize = usize::MAX;

    let hash = |i: usize| {
        let three = u32::from(data[i]) | u32::from(data[i + 1]) << 8 | u32::from(data[i + 2]) << 16;
        (three.wrapping_mul(0x9E37_79B1) >> 17) as usize
    };
    // For each hash the latest place, and for each place the one before it.
    let mut latest = vec![NONE; 1 << 15];
    let mut before = vec![NONE; WINDOW];
    let mut out = Output::default();
    let mut tokens = Vec::with_capacity(BLOCK);
    let mut i = 0;
    let mut noted = 0;
    while i < data.len() {
        let mut best = (0, 0);
        if i + MIN_MATCH <= data.len() {
            let longest = MAX_MATCH.min(data.len() - i);
            let mut at = latest[hash(i)];
            for _ in 0..TRIES {
                if at == NONE || i - at > WINDOW {
                    break;
                }
                // Only worth measuring if it could beat the best so far.
                if best.0 < longest && data[at + best.0] == data[i + best.0] {
                    let n = data[at..].iter().zip(&data[i..i + longest]).take_while(|(a, b)| a == b).count();
                    if n > best.0 {
                        best = (n, i - at);
                        if n >= GOOD {
                            break;
                        }
                    }
                }
                let next = before[at % WINDOW];
                // An older slot reused since would point forward.
                if next != NONE && next >= at {
                    break;
                }
                at = next;
            }
        }
        let step = if best.0 >= MIN_MATCH && !(best.0 == MIN_MATCH && best.1 > 4096) {
            tokens.push(Token::Repeat { length: best.0 as u16, distance: best.1 as u16 });
            best.0
        } else {
            tokens.push(Token::Byte(data[i]));
            1
        };
        i += step;
        while noted < i {
            if noted + MIN_MATCH <= data.len() {
                let h = hash(noted);
                before[noted % WINDOW] = latest[h];
                latest[h] = noted;
            }
            noted += 1;
        }
        if tokens.len() >= BLOCK && i < data.len() {
            write_block(&mut out, &tokens, false);
            tokens.clear();
        }
    }
    write_block(&mut out, &tokens, true);
    out.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn there_and_back(data: &[u8]) -> usize {
        let small = deflate(data);
        assert_eq!(inflate(&small, data.len()).as_deref(), Ok(data), "{} bytes", data.len());
        small.len()
    }

    fn noise(n: usize) -> Vec<u8> {
        let mut x = 0x1234_5678_9abc_def1u64;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect()
    }

    #[test]
    fn round_trips() {
        for data in [&b""[..], b"a", b"ab", b"abc", b"aaaaaaaaaaaaaaaaaaaaaaaaaa", b"abcabcabcabcabcabc"] {
            there_and_back(data);
        }
        let zeros = vec![0u8; 1_000_000];
        assert!(there_and_back(&zeros) < 6_000);
        assert!(there_and_back(&noise(300_000)) < 302_000);
        let mut xml = String::new();
        for i in 0..40_000 {
            xml.push_str(&format!("<vertex x=\"{}\" y=\"{}.5\" z=\"0\"/>\n", i % 977, i % 131));
        }
        assert!(there_and_back(xml.as_bytes()) < xml.len() / 5);
        // Repeats at the far edge of the window, and just past it.
        let block = noise(WINDOW + 10);
        there_and_back(&[&block[..], &block[..]].concat());
        there_and_back(&[&block[..WINDOW], &block[..WINDOW]].concat());
    }

    #[test]
    fn stored_and_fixed_blocks() {
        // A stored block "hi", and "abc" with the fixed codes.
        assert_eq!(inflate(&[0x01, 2, 0, 0xFD, 0xFF, b'h', b'i'], 10).unwrap(), b"hi");
        assert_eq!(inflate(&[0x4B, 0x4C, 0x4A, 0x06, 0x00], 10).unwrap(), b"abc");
    }

    #[test]
    fn output_is_capped_and_damage_is_an_error() {
        let small = deflate(&vec![7u8; 10_000]);
        assert!(inflate(&small, 9_999).is_err());
        for cut in 0..small.len() {
            assert!(inflate(&small[..cut], 10_000).is_err(), "cut at {cut}");
        }
        let good = deflate(b"the quick brown fox jumps over the lazy dog, the quick brown fox");
        let random = noise(200_000);
        let mut at = 0;
        for i in 0..20_000 {
            let mut bad = good.clone();
            bad[i % good.len()] ^= random[i] | 1;
            let _ = inflate(&bad, 1000);
            let n = random[at] as usize;
            let _ = inflate(&random[at..at + n], 1000);
            at = (at + 7) % (random.len() - 256);
        }
    }

    #[test]
    fn fitted_codes_stay_within_the_limit() {
        // Counts that would make a plain Huffman tree very deep.
        let mut counts = vec![1u32; 40];
        for i in 2..40 {
            counts[i] = counts[i - 1].saturating_add(counts[i - 2]).min(1 << 28);
        }
        for limit in [7, 15] {
            let l = fitted_lengths(&counts, limit);
            assert!(l.iter().all(|&x| x >= 1 && x as usize <= limit));
            // A complete code.
            assert_eq!(l.iter().map(|&x| 1u64 << (limit - x as usize)).sum::<u64>(), 1 << limit);
        }
    }
}
