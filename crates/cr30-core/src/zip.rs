//! The zip container a 3MF is: reading stored and deflated entries (with the
//! Zip64 forms some programs write), and writing deflated ones.

use crate::deflate::{deflate, inflate};

const LOCAL: u32 = 0x0403_4B50;
const CENTRAL: u32 = 0x0201_4B50;
const END: u32 = 0x0605_4B50;
const END64: u32 = 0x0606_4B50;
const LOCATOR64: u32 = 0x0706_4B50;

/// A file listed in an archive.
pub struct Entry {
    pub name: String,
    flags: u16,
    method: u16,
    crc: u32,
    packed: u64,
    size: u64,
    /// Where its local header starts.
    offset: u64,
}

pub struct Archive<'a> {
    data: &'a [u8],
    pub entries: Vec<Entry>,
}

fn u16_at(d: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn u64_at(d: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

/// The CRC-32 that zip entries carry.
pub fn crc32(data: &[u8]) -> u32 {
    // Eight tables let eight bytes be folded in at a time.
    static TABLES: std::sync::OnceLock<[[u32; 256]; 8]> = std::sync::OnceLock::new();
    let t = TABLES.get_or_init(|| {
        let mut t = [[0u32; 256]; 8];
        for i in 0..256 {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            t[0][i] = c;
        }
        for k in 1..8 {
            for i in 0..256 {
                t[k][i] = (t[k - 1][i] >> 8) ^ t[0][(t[k - 1][i] & 0xFF) as usize];
            }
        }
        t
    });
    let mut c = !0u32;
    let mut chunks = data.chunks_exact(8);
    for chunk in &mut chunks {
        let x = c ^ u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        c = t[7][(x & 0xFF) as usize]
            ^ t[6][(x >> 8 & 0xFF) as usize]
            ^ t[5][(x >> 16 & 0xFF) as usize]
            ^ t[4][(x >> 24) as usize]
            ^ t[3][chunk[4] as usize]
            ^ t[2][chunk[5] as usize]
            ^ t[1][chunk[6] as usize]
            ^ t[0][chunk[7] as usize];
    }
    for &b in chunks.remainder() {
        c = (c >> 8) ^ t[0][((c ^ u32::from(b)) & 0xFF) as usize];
    }
    !c
}

/// Where the central directory is: (start in `data`, entry count, bytes in
/// front of the archive).
fn directory(data: &[u8]) -> Option<(usize, u64, u64)> {
    // The end record is last, followed only by a comment of up to 64 KB.
    let lowest = data.len().saturating_sub(22 + 0xFFFF);
    let end = (lowest..=data.len().checked_sub(22)?)
        .rev()
        .find(|&i| u32_at(data, i) == Some(END) && u16_at(data, i + 20).is_some_and(|n| i + 22 + n as usize <= data.len()))?;
    let mut count = u64::from(u16_at(data, end + 10)?);
    let mut size = u64::from(u32_at(data, end + 12)?);
    let mut offset = u64::from(u32_at(data, end + 16)?);
    let mut directory_end = end;
    // Zip64 keeps the real numbers in a second record found through a locator.
    if let Some(locator) = end.checked_sub(20).filter(|&l| u32_at(data, l) == Some(LOCATOR64)) {
        let said = usize::try_from(u64_at(data, locator + 8)?).ok()?;
        // The record sits just before the locator when the offset is off by
        // bytes added in front of the archive.
        let record = [Some(said), locator.checked_sub(56)].into_iter().flatten().find(|&r| u32_at(data, r) == Some(END64))?;
        count = u64_at(data, record + 32)?;
        size = u64_at(data, record + 40)?;
        offset = u64_at(data, record + 48)?;
        directory_end = record;
    }
    let start = (directory_end as u64).checked_sub(size)?;
    let in_front = start.checked_sub(offset)?;
    Some((usize::try_from(start).ok()?, count, in_front))
}

impl Entry {
    /// The unpacked size the archive claims.
    pub fn size(&self) -> u64 {
        self.size
    }
}

impl<'a> Archive<'a> {
    pub fn open(data: &'a [u8]) -> Result<Archive<'a>, String> {
        let bad = || "not a zip file, or a damaged one".to_string();
        let (mut at, count, in_front) = directory(data).ok_or_else(bad)?;
        // Each entry takes at least 46 bytes, whatever the count claims.
        if count > (data.len() / 46) as u64 {
            return Err(bad());
        }
        let mut entries = Vec::with_capacity(count as usize);
        for _ in 0..count {
            if u32_at(data, at) != Some(CENTRAL) {
                return Err(bad());
            }
            let (entry, next) = entry(data, at, in_front).ok_or_else(bad)?;
            entries.push(entry);
            at = next;
        }
        Ok(Archive { data, entries })
    }

    pub fn find(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.name == name)
    }

    /// An entry's contents, refused if larger than `limit`.
    pub fn read(&self, e: &Entry, limit: u64) -> Result<Vec<u8>, String> {
        let fail = |why: &str| format!("{}: {why}", e.name);
        if e.flags & 1 != 0 {
            return Err(fail("is password protected"));
        }
        if e.size > limit {
            return Err(fail("unpacks to more than is allowed"));
        }
        let at = usize::try_from(e.offset).ok().filter(|&at| u32_at(self.data, at) == Some(LOCAL));
        let packed = at
            .and_then(|at| {
                let from = at.checked_add(30 + u16_at(self.data, at + 26)? as usize + u16_at(self.data, at + 28)? as usize)?;
                self.data.get(from..from.checked_add(usize::try_from(e.packed).ok()?)?)
            })
            .ok_or_else(|| fail("is cut short"))?;
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let contents = match e.method {
            0 if packed.len() <= limit => packed.to_vec(),
            0 => return Err(fail("unpacks to more than is allowed")),
            8 => inflate(packed, limit).map_err(fail)?,
            other => return Err(fail(&format!("uses a compression this can't read ({other})"))),
        };
        if contents.len() as u64 != e.size || crc32(&contents) != e.crc {
            return Err(fail("is damaged (wrong size or checksum)"));
        }
        Ok(contents)
    }
}

/// One central directory record, and where the next starts.
fn entry(data: &[u8], at: usize, in_front: u64) -> Option<(Entry, usize)> {
    let name_length = u16_at(data, at + 28)? as usize;
    let extra_length = u16_at(data, at + 30)? as usize;
    let comment_length = u16_at(data, at + 32)? as usize;
    let name = data.get(at + 46..at + 46 + name_length)?;
    let mut extra = data.get(at + 46 + name_length..at + 46 + name_length + extra_length)?;
    let mut size = u64::from(u32_at(data, at + 24)?);
    let mut packed = u64::from(u32_at(data, at + 20)?);
    let mut offset = u64::from(u32_at(data, at + 42)?);
    // A field too big for 32 bits is all ones, with the value in the Zip64
    // extra field, in this order.
    while extra.len() >= 4 {
        let (id, length) = (u16_at(extra, 0)?, u16_at(extra, 2)? as usize);
        let body = extra.get(4..4 + length)?;
        if id == 1 {
            let mut from = 0;
            for field in [&mut size, &mut packed, &mut offset] {
                if *field == u64::from(u32::MAX) {
                    *field = u64_at(body, from)?;
                    from += 8;
                }
            }
        }
        extra = &extra[4 + length..];
    }
    let e = Entry {
        name: String::from_utf8_lossy(name).into_owned(),
        flags: u16_at(data, at + 8)?,
        method: u16_at(data, at + 10)?,
        crc: u32_at(data, at + 16)?,
        packed,
        size,
        offset: offset.checked_add(in_front)?,
    };
    Some((e, at + 46 + name_length + extra_length + comment_length))
}

/// Builds an archive in memory.
#[derive(Default)]
pub struct Writer {
    out: Vec<u8>,
    directory: Vec<u8>,
    count: u16,
}

impl Writer {
    /// Add a file, compressed. Names are ASCII with `/` between folders.
    pub fn add(&mut self, name: &str, contents: &[u8]) -> Result<(), String> {
        let big = || format!("{name}: too large for a zip file");
        let packed = deflate(contents);
        let offset = u32::try_from(self.out.len()).map_err(|_| big())?;
        let size = u32::try_from(contents.len()).map_err(|_| big())?;
        let packed_size = u32::try_from(packed.len()).map_err(|_| big())?;
        let name_length = u16::try_from(name.len()).map_err(|_| big())?;
        self.count = self.count.checked_add(1).filter(|&n| n < u16::MAX).ok_or_else(big)?;
        // Version needed, flags (UTF-8 names), method, time, date (1 Jan 1980),
        // checksum, sizes, name length, extra length.
        let mut common = Vec::with_capacity(26);
        for field in [20u16, 0x0800, 8, 0, 0x21] {
            common.extend(field.to_le_bytes());
        }
        for field in [crc32(contents), packed_size, size] {
            common.extend(field.to_le_bytes());
        }
        common.extend(name_length.to_le_bytes());
        common.extend(0u16.to_le_bytes());

        self.out.extend(LOCAL.to_le_bytes());
        self.out.extend(&common);
        self.out.extend(name.as_bytes());
        self.out.extend(&packed);

        self.directory.extend(CENTRAL.to_le_bytes());
        self.directory.extend(20u16.to_le_bytes()); // made by
        self.directory.extend(&common);
        // Comment length, disk, internal and external attributes.
        self.directory.extend([0u8; 10]);
        self.directory.extend(offset.to_le_bytes());
        self.directory.extend(name.as_bytes());
        Ok(())
    }

    pub fn finish(mut self) -> Result<Vec<u8>, String> {
        let big = |_| "too large for a zip file".to_string();
        let offset = u32::try_from(self.out.len()).map_err(big)?;
        let size = u32::try_from(self.directory.len()).map_err(big)?;
        self.out.append(&mut self.directory);
        self.out.extend(END.to_le_bytes());
        self.out.extend([0u8; 4]); // disk numbers
        self.out.extend(self.count.to_le_bytes());
        self.out.extend(self.count.to_le_bytes());
        self.out.extend(size.to_le_bytes());
        self.out.extend(offset.to_le_bytes());
        self.out.extend(0u16.to_le_bytes()); // comment length
        Ok(self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        let mut w = Writer::default();
        w.add("a.txt", b"hello hello hello").unwrap();
        w.add("3D/empty.model", b"").unwrap();
        w.finish().unwrap()
    }

    #[test]
    fn known_checksums() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b"The quick brown fox jumps over the lazy dog"), 0x414F_A339);
    }

    #[test]
    fn writes_and_reads_back() {
        let bytes = sample();
        let a = Archive::open(&bytes).unwrap();
        let names: Vec<_> = a.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["a.txt", "3D/empty.model"]);
        assert_eq!(a.read(a.find("a.txt").unwrap(), 100).unwrap(), b"hello hello hello");
        assert_eq!(a.read(&a.entries[1], 100).unwrap(), b"");
        assert!(a.read(&a.entries[0], 16).is_err());
        // Bytes in front, as in a self-extracting file.
        let shifted = [b"junk in front".as_slice(), &bytes].concat();
        let a = Archive::open(&shifted).unwrap();
        assert_eq!(a.read(&a.entries[0], 100).unwrap(), b"hello hello hello");
    }

    #[test]
    fn damage_is_an_error_never_a_crash() {
        let good = sample();
        for cut in 0..good.len() {
            assert!(Archive::open(&good[..cut]).is_err(), "cut at {cut}");
        }
        for at in 0..good.len() {
            for flip in [0x01, 0x80, 0xFF] {
                let mut bad = good.clone();
                bad[at] ^= flip;
                if let Ok(a) = Archive::open(&bad) {
                    for e in &a.entries {
                        let _ = a.read(e, 1000);
                    }
                }
            }
        }
    }
}
