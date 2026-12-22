//! Unpacking an ODB++ job from memory: `.tgz` / `.tar.gz`, `.tar`, `.zip`, and single files
//! compressed with gzip or Unix `compress` (`.z`, `.Z`), as ODB++ writers store `features.z`.
//!
//! Nothing here touches a file system, so the reader works the same in a browser. [`unpack`]
//! gives all files of an archive, [`entry_names`] only their names, [`sniff`] tells what some
//! bytes are, and [`decompress`] undoes gzip or `compress` of a single file.
//!
//! Paths come out as the archive has them. They may be absolute or hold `..`, so check them
//! before writing files.

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

use crate::Error;

/// Most bytes one job may unpack to, in total.
pub const MAX_UNPACKED: usize = 1 << 30;
/// Most entries one archive may hold.
pub const MAX_ENTRIES: usize = 500_000;

/// What kind of container some bytes are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Container {
    /// gzip stream (`1F 8B`).
    Gzip,
    /// Unix `compress` stream (`1F 9D`).
    Compress,
    /// ZIP archive (`PK 03 04` or an empty archive's `PK 05 06`).
    Zip,
    /// POSIX or GNU tar archive.
    Tar,
    /// Anything else.
    Plain,
}

/// Recognises a container from its first bytes.
pub fn sniff(bytes: &[u8]) -> Container {
    match bytes {
        [0x1F, 0x8B, ..] => Container::Gzip,
        [0x1F, 0x9D, ..] => Container::Compress,
        [b'P', b'K', 3, 4, ..] | [b'P', b'K', 5, 6, ..] => Container::Zip,
        _ if is_tar(bytes) => Container::Tar,
        _ => Container::Plain,
    }
}

fn is_tar(bytes: &[u8]) -> bool {
    if bytes.len() < 512 {
        return false;
    }
    if &bytes[257..262] == b"ustar" {
        return true;
    }
    // Old (v7) tar has no magic: check the header checksum.
    let stored = octal(&bytes[148..156]);
    let sum: u64 = bytes[..512]
        .iter()
        .enumerate()
        .map(|(i, &b)| {
            if (148..156).contains(&i) {
                32
            } else {
                u64::from(b)
            }
        })
        .sum();
    stored == Some(sum) && bytes[0] != 0
}

/// Undoes one layer of gzip or `compress`; other bytes are returned as they are. The members of
/// a gzip stream are joined, each checked against its length and CRC-32.
///
/// # Errors
///
/// A damaged stream, or one that unpacks past `limit` bytes.
pub fn decompress(bytes: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
    expand(bytes, limit).map_err(|e| match e {
        Fault::TooLarge => Error::TooLarge(e.text(limit)),
        Fault::Damaged(_) => damaged(e.text(limit)),
    })
}

fn damaged(why: impl Into<String>) -> Error {
    Error::Archive(why.into())
}

/// Why a compressed stream was not unpacked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fault {
    /// It holds more bytes than allowed.
    TooLarge,
    /// It cannot be read.
    Damaged(&'static str),
}

impl Fault {
    fn text(self, limit: usize) -> String {
        match self {
            Self::TooLarge => format!("stream unpacks to more than {limit} bytes"),
            Self::Damaged(why) => why.to_owned(),
        }
    }
}

/// [`decompress`], telling a stream that is too large from a damaged one.
pub(super) fn expand(bytes: &[u8], limit: usize) -> Result<Vec<u8>, Fault> {
    match sniff(bytes) {
        Container::Gzip => gunzip(bytes, limit),
        Container::Compress => uncompress(bytes, limit),
        _ if bytes.len() > limit => Err(Fault::TooLarge),
        _ => Ok(bytes.to_vec()),
    }
}

/// Unpacks an archive (optionally gzip or `compress` around a tar or zip) into its
/// files: `(path, contents)`, in archive order, directories left out. Bytes that are no
/// archive give one entry named `name`.
///
/// # Errors
///
/// A damaged archive (also a checksum that does not match), or one that unpacks past
/// [`MAX_UNPACKED`] bytes or [`MAX_ENTRIES`] entries.
pub fn unpack(name: &str, bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, Error> {
    match sniff(bytes) {
        Container::Gzip | Container::Compress => {
            let inner = decompress(bytes, MAX_UNPACKED)?;
            match sniff(&inner) {
                Container::Tar | Container::Zip => unpack(name, &inner),
                _ => Ok(vec![(strip_compressed_suffix(name).to_owned(), inner)]),
            }
        }
        Container::Zip => unzip(bytes),
        Container::Tar => untar(bytes),
        Container::Plain => Ok(vec![(name.to_owned(), decompress(bytes, MAX_UNPACKED)?)]),
    }
}

/// The paths [`unpack`] would give, without unpacking the files: a zip is answered from its
/// directory and a tar from its headers. Only a gzip or `compress` layer around the archive is
/// undone, in memory.
///
/// # Errors
///
/// As [`unpack`], except that damage inside a zip entry is not noticed.
pub fn entry_names(name: &str, bytes: &[u8]) -> Result<Vec<String>, Error> {
    let mut names = Vec::new();
    match sniff(bytes) {
        Container::Gzip | Container::Compress => {
            let inner = decompress(bytes, MAX_UNPACKED)?;
            match sniff(&inner) {
                Container::Tar | Container::Zip => return entry_names(name, &inner),
                _ => names.push(strip_compressed_suffix(name).to_owned()),
            }
        }
        Container::Zip => zip_entries(bytes, |e| {
            names.push(e.name);
            Ok(())
        })?,
        Container::Tar => tar_entries(bytes, |name, _| names.push(name))?,
        Container::Plain => names.push(name.to_owned()),
    }
    Ok(names)
}

fn strip_compressed_suffix(name: &str) -> &str {
    for s in [".tgz", ".gz", ".z", ".Z"] {
        if let Some(stem) = name.strip_suffix(s) {
            return stem;
        }
    }
    name
}

fn octal(field: &[u8]) -> Option<u64> {
    let text = std::str::from_utf8(field).ok()?;
    let digits = text.trim_matches(|c: char| c == '\0' || c == ' ');
    if digits.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(digits, 8).ok()
}

/// A tar size field: octal text, or GNU base-256 when the top bit is set.
fn tar_size(field: &[u8]) -> Option<u64> {
    if field.first().is_some_and(|b| b & 0x80 != 0) {
        let mut v: u64 = u64::from(field[0] & 0x7F);
        for &b in &field[1..] {
            v = v.checked_mul(256)?.checked_add(u64::from(b))?;
        }
        Some(v)
    } else {
        octal(field)
    }
}

fn c_string(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

fn untar(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, Error> {
    let mut out = Vec::new();
    tar_entries(bytes, |name, data| out.push((name, data.to_vec())))?;
    Ok(out)
}

/// Gives `file` the name and contents of every file of a tar.
fn tar_entries(bytes: &[u8], mut file: impl FnMut(String, &[u8])) -> Result<(), Error> {
    let mut count = 0usize;
    let mut total = 0usize;
    let mut at = 0usize;
    let mut long_name: Option<String> = None;
    let mut pax_path: Option<String> = None;
    while at + 512 <= bytes.len() {
        let h = &bytes[at..at + 512];
        if h.iter().all(|&b| b == 0) {
            return Ok(());
        }
        let size = tar_size(&h[124..136]).ok_or_else(|| damaged("tar: bad size field"))?;
        let size = usize::try_from(size).map_err(|_| damaged("tar: entry too large"))?;
        let data_start = at + 512;
        let data_end = data_start
            .checked_add(size)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| damaged("tar: archive is cut short"))?;
        let data = &bytes[data_start..data_end];
        let kind = h[156];
        match kind {
            b'L' => long_name = Some(c_string(data)),
            b'x' => pax_path = pax_record(data, "path"),
            b'g' => {}
            b'0' | 0 | b'7' => {
                let mut name = c_string(&h[0..100]);
                // Only a POSIX header has a prefix. GNU's magic is `ustar  \0`, and an
                // incremental GNU archive keeps the access and change times there.
                if &h[257..263] == b"ustar\0" {
                    let prefix = c_string(&h[345..500]);
                    if !prefix.is_empty() {
                        name = format!("{prefix}/{name}");
                    }
                }
                let name = pax_path.take().or(long_name.take()).unwrap_or(name);
                total = total.saturating_add(size);
                if total > MAX_UNPACKED {
                    return Err(Error::TooLarge(format!(
                        "archive unpacks to more than {MAX_UNPACKED} bytes"
                    )));
                }
                if count >= MAX_ENTRIES {
                    return Err(Error::TooLarge(format!(
                        "archive holds more than {MAX_ENTRIES} files"
                    )));
                }
                count += 1;
                file(name, data);
            }
            _ => {
                long_name = None;
                pax_path = None;
            }
        }
        at = data_start + size.div_ceil(512) * 512;
    }
    // Less than a header is left: a file cut inside one, unless it is only padding.
    if bytes
        .get(at..)
        .is_some_and(|rest| rest.iter().any(|&b| b != 0))
    {
        return Err(damaged("tar: archive is cut short"));
    }
    Ok(())
}

/// The value of `key` in a pax extended header (`"<len> key=value\n"` records).
fn pax_record(data: &[u8], key: &str) -> Option<String> {
    let text = String::from_utf8_lossy(data);
    text.lines().find_map(|line| {
        let (_, rest) = line.split_once(' ')?;
        let (k, v) = rest.split_once('=')?;
        (k == key).then(|| v.to_owned())
    })
}

fn le16(b: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_le_bytes(
        b.get(at..at + 2)?.try_into().ok()?,
    )))
}

fn le32(b: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?)).ok()
}

/// One file of a zip, as its central directory lists it.
struct ZipEntry {
    name: String,
    method: usize,
    crc: usize,
    packed: usize,
    size: usize,
    /// Where its local header is.
    local: usize,
}

/// Gives `file` every file of a zip's central directory (at most 65 535, the format's limit).
fn zip_entries(
    bytes: &[u8],
    mut file: impl FnMut(ZipEntry) -> Result<(), Error>,
) -> Result<(), Error> {
    // The end of central directory record is in the last 64 KiB + 22 bytes.
    let floor = bytes.len().saturating_sub(65_557);
    let eocd = (floor..bytes.len().saturating_sub(21))
        .rev()
        .find(|&i| bytes[i..].starts_with(b"PK\x05\x06"))
        .ok_or_else(|| damaged("zip: no central directory"))?;
    let count = le16(bytes, eocd + 10).ok_or_else(|| damaged("zip: cut short"))?;
    let mut at = le32(bytes, eocd + 16).ok_or_else(|| damaged("zip: cut short"))?;
    if count == 0xFFFF || at == 0xFFFF_FFFF {
        return Err(damaged("zip: ZIP64 archives are not supported"));
    }
    for _ in 0..count {
        let bad = || damaged("zip: damaged central directory");
        if !bytes
            .get(at..)
            .is_some_and(|b| b.starts_with(b"PK\x01\x02"))
        {
            return Err(bad());
        }
        let name_len = le16(bytes, at + 28).ok_or_else(bad)?;
        let extra_len = le16(bytes, at + 30).ok_or_else(bad)?;
        let comment_len = le16(bytes, at + 32).ok_or_else(bad)?;
        let name = bytes.get(at + 46..at + 46 + name_len).ok_or_else(bad)?;
        let entry = ZipEntry {
            name: String::from_utf8_lossy(name).replace('\\', "/"),
            method: le16(bytes, at + 10).ok_or_else(bad)?,
            crc: le32(bytes, at + 16).ok_or_else(bad)?,
            packed: le32(bytes, at + 20).ok_or_else(bad)?,
            size: le32(bytes, at + 24).ok_or_else(bad)?,
            local: le32(bytes, at + 42).ok_or_else(bad)?,
        };
        at += 46 + name_len + extra_len + comment_len;
        if entry.name.ends_with('/') {
            continue;
        }
        if entry.packed == 0xFFFF_FFFF || entry.size == 0xFFFF_FFFF {
            return Err(damaged("zip: ZIP64 archives are not supported"));
        }
        file(entry)?;
    }
    Ok(())
}

fn unzip(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, Error> {
    let mut out = Vec::new();
    let mut total = 0usize;
    zip_entries(bytes, |e| {
        let name = e.name;
        let bad = || damaged(format!("zip: damaged entry {name}"));
        if !bytes
            .get(e.local..)
            .is_some_and(|b| b.starts_with(b"PK\x03\x04"))
        {
            return Err(bad());
        }
        let start = e.local
            + 30
            + le16(bytes, e.local + 26).ok_or_else(bad)?
            + le16(bytes, e.local + 28).ok_or_else(bad)?;
        let raw = bytes
            .get(start..)
            .and_then(|tail| tail.get(..e.packed))
            .ok_or_else(bad)?;
        total = total.saturating_add(e.size);
        if total > MAX_UNPACKED {
            return Err(Error::TooLarge(format!(
                "archive unpacks to more than {MAX_UNPACKED} bytes"
            )));
        }
        let data = match e.method {
            0 => raw.to_vec(),
            8 => {
                let mut out = Inflated::default();
                out.member(raw, e.size)
                    .map_err(|f| damaged(format!("zip: {name}: {}", f.text(e.size))))?;
                out.finish()
            }
            m => return Err(damaged(format!("zip: {name} uses compression method {m}"))),
        };
        if data.len() != e.size {
            return Err(bad());
        }
        if crc32(&data) as usize != e.crc {
            return Err(damaged(format!("zip: {name} does not match its checksum")));
        }
        out.push((name, data));
        Ok(())
    })?;
    Ok(out)
}

/// The output of one or more raw DEFLATE streams. `data[..len]` is inflated; the rest is room
/// for more, kept across streams so that it is cleared once however many there are.
#[derive(Default)]
struct Inflated {
    data: Vec<u8>,
    len: usize,
}

impl Inflated {
    /// Inflates one stream from `input` after the bytes already here, and returns the number
    /// of input bytes it used. All streams together hold at most `limit` bytes.
    fn member(&mut self, input: &[u8], limit: usize) -> Result<usize, Fault> {
        let mut state = InflateState::new_boxed(DataFormat::Raw);
        let mut used = 0;
        // One byte past the limit tells a full stream from one that is too large.
        let most = limit.saturating_add(1);
        if self.data.is_empty() {
            let guess = input.len().saturating_mul(4).max(1 << 10);
            self.data.resize(guess.min(most), 0);
        }
        loop {
            if self.len == self.data.len() {
                let more = self.data.len().saturating_mul(2).min(most);
                self.data.resize(more, 0);
            }
            let r = inflate(
                &mut state,
                &input[used..],
                &mut self.data[self.len..],
                MZFlush::None,
            );
            used += r.bytes_consumed;
            self.len += r.bytes_written;
            if self.len > limit {
                return Err(Fault::TooLarge);
            }
            match r.status {
                Ok(MZStatus::StreamEnd) => return Ok(used),
                Ok(_) | Err(MZError::Buf) => {
                    let stuck = r.bytes_consumed == 0 && r.bytes_written == 0;
                    if stuck && self.len < self.data.len() {
                        return Err(Fault::Damaged("deflate stream is cut short"));
                    }
                }
                Err(_) => return Err(Fault::Damaged("damaged deflate stream")),
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.data.truncate(self.len);
        self.data
    }
}

/// A gzip file (RFC 1952): its members joined, trailing zero padding ignored.
fn gunzip(bytes: &[u8], limit: usize) -> Result<Vec<u8>, Fault> {
    let mut out = Inflated::default();
    let mut rest = bytes;
    loop {
        let body = gzip_body(rest)?;
        let start = out.len;
        let used = out.member(body, limit)?;
        let trailer = (le32(body, used), le32(body, used + 4));
        let (Some(crc), Some(size)) = trailer else {
            return Err(Fault::Damaged("gzip: cut short"));
        };
        let member = &out.data[start..out.len];
        // The size is written modulo 2^32.
        if crc32(member) as usize != crc || member.len() as u32 as usize != size {
            return Err(Fault::Damaged("gzip: contents do not match their checksum"));
        }
        rest = &body[used + 8..];
        if rest.iter().all(|&b| b == 0) {
            return Ok(out.finish());
        }
    }
}

/// The DEFLATE data after a gzip member's header.
fn gzip_body(bytes: &[u8]) -> Result<&[u8], Fault> {
    let short = Fault::Damaged("gzip: header cut short");
    let &[0x1F, 0x8B, method, flags, ..] = bytes else {
        return Err(Fault::Damaged("gzip: not a gzip member"));
    };
    if method != 8 || flags & 0xE0 != 0 {
        return Err(Fault::Damaged("gzip: not a deflate stream"));
    }
    let mut at = 10usize;
    if flags & 4 != 0 {
        at += 2 + le16(bytes, at).ok_or(short)?;
    }
    for bit in [8u8, 16] {
        if flags & bit != 0 {
            let end = bytes
                .get(at..)
                .and_then(|b| b.iter().position(|&c| c == 0))
                .ok_or(short)?;
            at += end + 1;
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    bytes.get(at..).ok_or(short)
}

const fn crc_table() -> [u32; 256] {
    let mut table = [0; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
}

static CRC_TABLE: [u32; 256] = crc_table();

/// The CRC-32 of gzip and zip.
fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, b| {
        CRC_TABLE[usize::from((c as u8) ^ b)] ^ (c >> 8)
    })
}

/// Unix `compress` (LZW, `.Z`) decoder.
fn uncompress(bytes: &[u8], limit: usize) -> Result<Vec<u8>, Fault> {
    if bytes.len() < 3 {
        return Err(Fault::Damaged("compress: header cut short"));
    }
    let max_bits = u32::from(bytes[2] & 0x1F);
    let block_mode = bytes[2] & 0x80 != 0;
    if !(9..=16).contains(&max_bits) {
        return Err(Fault::Damaged("compress: unsupported code width"));
    }
    let data = &bytes[3..];
    let first_free: usize = if block_mode { 257 } else { 256 };
    // Each code is a prefix code and a last byte.
    let mut prefix: Vec<u32> = vec![0; 1 << max_bits];
    let mut suffix: Vec<u8> = (0..1usize << max_bits).map(|i| i as u8).collect();
    let mut next = first_free;
    let mut bits = 9u32;
    let mut out: Vec<u8> = Vec::with_capacity(data.len().saturating_mul(3).min(limit));
    let mut stack: Vec<u8> = Vec::new();
    let mut prev: Option<u32> = None;
    let mut first_byte = 0u8;
    // Codes come in groups of 8 of the same width; a width change skips to the next group.
    let mut bit_pos: usize = 0;
    let mut group_start: usize = 0;
    let total_bits = data.len().checked_mul(8).ok_or(Fault::TooLarge)?;
    while bit_pos + bits as usize <= total_bits {
        let mut code: u32 = 0;
        for k in 0..bits as usize {
            let b = bit_pos + k;
            if data[b / 8] >> (b % 8) & 1 == 1 {
                code |= 1 << k;
            }
        }
        bit_pos += bits as usize;
        if block_mode && code == 256 {
            next = first_free;
            prev = None;
            // Skip to the end of the current group of 8 codes.
            let group = bits as usize * 8;
            let used = bit_pos - group_start;
            bit_pos = group_start + used.div_ceil(group) * group;
            bits = 9;
            group_start = bit_pos;
            continue;
        }
        let Some(p) = prev else {
            if code > 255 {
                return Err(Fault::Damaged("compress: damaged stream"));
            }
            if out.len() == limit {
                return Err(Fault::TooLarge);
            }
            first_byte = code as u8;
            out.push(first_byte);
            prev = Some(code);
            continue;
        };
        let code_us = code as usize;
        let mut c = match code_us.cmp(&next) {
            std::cmp::Ordering::Less => code,
            std::cmp::Ordering::Equal => {
                stack.push(first_byte);
                p
            }
            std::cmp::Ordering::Greater => return Err(Fault::Damaged("compress: damaged stream")),
        };
        while c as usize >= first_free {
            stack.push(suffix[c as usize]);
            c = prefix[c as usize];
        }
        first_byte = c as u8;
        stack.push(first_byte);
        if stack.len() > limit - out.len() {
            return Err(Fault::TooLarge);
        }
        out.extend(stack.drain(..).rev());
        if next < 1 << max_bits {
            prefix[next] = p;
            suffix[next] = first_byte;
            next += 1;
            if next >= 1 << bits && bits < max_bits {
                let group = bits as usize * 8;
                let used = bit_pos - group_start;
                bit_pos = group_start + used.div_ceil(group) * group;
                bits += 1;
                group_start = bit_pos;
            }
        }
        prev = Some(code);
    }
    Ok(out)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn tar_entry(name: &str, data: &[u8]) -> Vec<u8> {
        let mut h = vec![0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        h[100..107].copy_from_slice(b"0000644");
        let size = format!("{:011o}", data.len());
        h[124..135].copy_from_slice(size.as_bytes());
        h[156] = b'0';
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[148..156].copy_from_slice(b"        ");
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        let mut out = h;
        out.extend_from_slice(data);
        out.resize(out.len().div_ceil(512) * 512, 0);
        out
    }

    #[test]
    fn tar_and_gzip_round_trip() {
        let mut tar = tar_entry("job/matrix/matrix", b"STEP {\n}\n");
        tar.extend(tar_entry("job/misc/info", b"UNITS=MM\n"));
        tar.extend(vec![0u8; 1024]);
        let files = unpack("job.tar", &tar).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].0, "job/matrix/matrix");
        assert_eq!(files[1].1, b"UNITS=MM\n");
        let again = unpack("job.tgz", &gzip(&tar)).unwrap();
        assert_eq!(again, files);
        let names: Vec<String> = files.into_iter().map(|f| f.0).collect();
        assert_eq!(entry_names("job.tar", &tar).unwrap(), names);
        assert_eq!(entry_names("job.tgz", &gzip(&tar)).unwrap(), names);
        assert!(entry_names("job.tar", &tar[..515]).is_err());
        assert_eq!(
            entry_names("features.gz", &gzip(b"x")).unwrap(),
            ["features"]
        );
        assert_eq!(entry_names("notes", b"x").unwrap(), ["notes"]);
    }

    /// A gzip member of `data`: header, raw deflate, trailer.
    pub(in crate::odb) fn gzip(data: &[u8]) -> Vec<u8> {
        let mut gz = vec![0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 3];
        gz.extend(miniz_oxide::deflate::compress_to_vec(data, 6));
        gz.extend(crc32(data).to_le_bytes());
        gz.extend((data.len() as u32).to_le_bytes());
        gz
    }

    /// G7-4
    #[test]
    fn gzip_members_are_joined_and_checked() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let (a, b) = (b"L 0 0 1 0 0 P 0\n".repeat(300), b"L 5 5 6 5 0 P 0\n");
        let mut file = gzip(&a);
        // The second member has an extra field, a name, a comment and a header checksum.
        file.extend([0x1F, 0x8B, 8, 0x1E, 0, 0, 0, 0, 0, 3, 2, 0, 9, 9]);
        file.extend(b"name\0comment\0\x01\x02");
        file.extend(&gzip(b)[10..]);
        let joined = [&a[..], b].concat();
        assert_eq!(decompress(&file, joined.len()).unwrap(), joined);
        assert_eq!(expand(&file, joined.len() - 1), Err(Fault::TooLarge));
        file.extend([0; 600]);
        assert_eq!(decompress(&file, 1 << 20).unwrap(), joined);
        file.push(1);
        assert!(decompress(&file, 1 << 20).is_err());

        let good = gzip(b);
        let n = good.len();
        for (at, what) in [(n - 8, "crc"), (n - 1, "size"), (3, "reserved flags")] {
            let mut bad = good.clone();
            bad[at] ^= 0x80;
            assert!(decompress(&bad, 1 << 20).is_err(), "{what}");
        }
        for end in 0..n {
            assert!(gunzip(&good[..end], 1 << 20).is_err(), "cut at {end}");
        }
        assert_eq!(decompress(&gzip(b""), 0).unwrap(), b"");
    }

    #[test]
    fn many_gzip_members_inflate_in_linear_time() {
        let piece = b"0123456789abcdef".repeat(16);
        let file = gzip(&piece).repeat(5_000);
        assert_eq!(decompress(&file, 1 << 30).unwrap(), piece.repeat(5_000));
    }

    #[test]
    fn byte_limits_include_plain_data_and_the_first_lzw_literal() {
        assert_eq!(
            decompress(b"abc", 2),
            Err(Error::TooLarge(
                "stream unpacks to more than 2 bytes".to_owned()
            ))
        );
        assert_eq!(decompress(b"abc", 3).unwrap(), b"abc");
        let literal = [0x1f, 0x9d, 0x90, b'A', 0];
        assert!(decompress(&literal, 0).is_err());
        assert_eq!(decompress(&literal, 1).unwrap(), b"A");
    }

    #[test]
    fn compress_decodes_lzw() {
        // `printf 'TOBEORNOTTOBEORTOBEORNOT' | compress -c`, checked with `gzip -dc`.
        let z = [
            0x1f, 0x9d, 0x90, 0x54, 0x9e, 0x08, 0x29, 0xf2, 0x44, 0x8a, 0x93, 0x27, 0x54, 0x02,
            0x0e, 0x2c, 0xa8, 0x90, 0xa0, 0x41, 0x84,
        ];
        assert_eq!(
            decompress(&z, 1000).unwrap(),
            b"TOBEORNOTTOBEORTOBEORNOT".to_vec()
        );
        // Long enough for the code width to grow from 9 to 12 bits.
        // The compressed stream stores LF. Git may check the text fixture
        // out with CRLF on Windows. Compare the decoded bytes unchanged.
        let plain = include_str!("../../tests/odb/compress/features").replace("\r\n", "\n");
        let packed = include_bytes!("../../tests/odb/compress/features.Z");
        assert_eq!(decompress(packed, 1 << 20).unwrap(), plain.as_bytes());
    }
}
