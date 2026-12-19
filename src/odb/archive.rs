//! Unpacking an ODB++ job from memory: `.tgz` / `.tar.gz`, `.tar`, `.zip`, and single files
//! compressed with gzip or Unix `compress` (`.z`, `.Z`), as ODB++ writers store `features.z`.
//!
//! Nothing here touches a file system, so the reader works the same in a browser.

use miniz_oxide::inflate::{self, TINFLStatus};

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

/// Undoes one layer of gzip or `compress`; other bytes are returned as they are.
///
/// # Errors
///
/// A damaged stream, or one that unpacks past `limit` bytes.
pub fn decompress(bytes: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    match sniff(bytes) {
        Container::Gzip => gunzip(bytes, limit),
        Container::Compress => uncompress(bytes, limit),
        _ if bytes.len() > limit => Err(format!("stream unpacks to more than {limit} bytes")),
        _ => Ok(bytes.to_vec()),
    }
}

/// Unpacks an archive (optionally gzip or `compress` around a tar or zip) into its
/// files: `(path, contents)`, in archive order, directories left out. Bytes that are no
/// archive give one entry named `name`.
///
/// # Errors
///
/// A damaged archive, or one that unpacks past [`MAX_UNPACKED`] bytes or [`MAX_ENTRIES`]
/// entries.
pub fn unpack(name: &str, bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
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

fn untar(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut out = Vec::new();
    let mut total = 0usize;
    let mut at = 0usize;
    let mut long_name: Option<String> = None;
    let mut pax_path: Option<String> = None;
    while at + 512 <= bytes.len() {
        let h = &bytes[at..at + 512];
        if h.iter().all(|&b| b == 0) {
            break;
        }
        let size = tar_size(&h[124..136]).ok_or("tar: bad size field")?;
        let size = usize::try_from(size).map_err(|_| "tar: entry too large")?;
        let data_start = at + 512;
        let data_end = data_start
            .checked_add(size)
            .filter(|&e| e <= bytes.len())
            .ok_or("tar: archive is cut short")?;
        let data = &bytes[data_start..data_end];
        let kind = h[156];
        match kind {
            b'L' => long_name = Some(c_string(data)),
            b'x' => pax_path = pax_record(data, "path"),
            b'g' => {}
            b'0' | 0 | b'7' => {
                let mut name = c_string(&h[0..100]);
                if &h[257..262] == b"ustar" {
                    let prefix = c_string(&h[345..500]);
                    if !prefix.is_empty() {
                        name = format!("{prefix}/{name}");
                    }
                }
                let name = pax_path.take().or(long_name.take()).unwrap_or(name);
                total = total.saturating_add(size);
                if total > MAX_UNPACKED {
                    return Err(format!("archive unpacks to more than {MAX_UNPACKED} bytes"));
                }
                if out.len() >= MAX_ENTRIES {
                    return Err(format!("archive holds more than {MAX_ENTRIES} files"));
                }
                out.push((name, data.to_vec()));
            }
            _ => {
                long_name = None;
                pax_path = None;
            }
        }
        at = data_start + size.div_ceil(512) * 512;
    }
    Ok(out)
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

fn unzip(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    // The end of central directory record is in the last 64 KiB + 22 bytes.
    let floor = bytes.len().saturating_sub(65_557);
    let eocd = (floor..bytes.len().saturating_sub(21))
        .rev()
        .find(|&i| bytes[i..].starts_with(b"PK\x05\x06"))
        .ok_or("zip: no central directory")?;
    let count = le16(bytes, eocd + 10).ok_or("zip: cut short")?;
    let mut at = le32(bytes, eocd + 16).ok_or("zip: cut short")?;
    if count == 0xFFFF || at == 0xFFFF_FFFF {
        return Err("zip: ZIP64 archives are not supported".to_owned());
    }
    let mut out = Vec::with_capacity(count.min(MAX_ENTRIES));
    let mut total = 0usize;
    for _ in 0..count {
        let bad = || "zip: damaged central directory".to_owned();
        if !bytes
            .get(at..)
            .is_some_and(|b| b.starts_with(b"PK\x01\x02"))
        {
            return Err(bad());
        }
        let method = le16(bytes, at + 10).ok_or_else(bad)?;
        let packed = le32(bytes, at + 20).ok_or_else(bad)?;
        let size = le32(bytes, at + 24).ok_or_else(bad)?;
        let name_len = le16(bytes, at + 28).ok_or_else(bad)?;
        let extra_len = le16(bytes, at + 30).ok_or_else(bad)?;
        let comment_len = le16(bytes, at + 32).ok_or_else(bad)?;
        let local = le32(bytes, at + 42).ok_or_else(bad)?;
        let name = bytes.get(at + 46..at + 46 + name_len).ok_or_else(bad)?;
        let name = String::from_utf8_lossy(name).replace('\\', "/");
        at += 46 + name_len + extra_len + comment_len;
        if name.ends_with('/') {
            continue;
        }
        if packed == 0xFFFF_FFFF || size == 0xFFFF_FFFF {
            return Err("zip: ZIP64 archives are not supported".to_owned());
        }
        let lbad = || format!("zip: damaged entry {name}");
        if !bytes
            .get(local..)
            .is_some_and(|b| b.starts_with(b"PK\x03\x04"))
        {
            return Err(lbad());
        }
        let start = local
            + 30
            + le16(bytes, local + 26).ok_or_else(lbad)?
            + le16(bytes, local + 28).ok_or_else(lbad)?;
        let raw = bytes
            .get(start..)
            .and_then(|tail| tail.get(..packed))
            .ok_or_else(lbad)?;
        total = total.saturating_add(size);
        if total > MAX_UNPACKED {
            return Err(format!("archive unpacks to more than {MAX_UNPACKED} bytes"));
        }
        let data = match method {
            0 if packed == size => raw.to_vec(),
            0 => return Err(lbad()),
            8 => inflate_raw(raw, size.max(1))?,
            m => return Err(format!("zip: {name} uses compression method {m}")),
        };
        if data.len() != size {
            return Err(lbad());
        }
        if out.len() >= MAX_ENTRIES {
            return Err(format!("archive holds more than {MAX_ENTRIES} files"));
        }
        out.push((name, data));
    }
    Ok(out)
}

fn inflate_raw(raw: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    inflate::decompress_to_vec_with_limit(raw, limit).map_err(|e| match e.status {
        TINFLStatus::HasMoreOutput => format!("stream unpacks to more than {limit} bytes"),
        s => format!("damaged deflate stream ({s:?})"),
    })
}

fn gunzip(bytes: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    let bad = || "gzip: header cut short".to_owned();
    if bytes.len() < 18 || bytes[2] != 8 {
        return Err("gzip: not a deflate stream".to_owned());
    }
    let flags = bytes[3];
    let mut at = 10usize;
    if flags & 4 != 0 {
        at += 2 + le16(bytes, at).ok_or_else(bad)?;
    }
    for bit in [8u8, 16] {
        if flags & bit != 0 {
            let end = bytes
                .get(at..)
                .and_then(|b| b.iter().position(|&c| c == 0))
                .ok_or_else(bad)?;
            at += end + 1;
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    let body = bytes.get(at..).ok_or_else(bad)?;
    // `decompress_to_vec_with_limit` stops at the end of the deflate stream; trailing members
    // (concatenated gzip) are rare in ODB++ and ignored.
    inflate_raw(body, limit)
}

/// Unix `compress` (LZW, `.Z`) decoder.
fn uncompress(bytes: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    if bytes.len() < 3 {
        return Err("compress: header cut short".to_owned());
    }
    let max_bits = u32::from(bytes[2] & 0x1F);
    let block_mode = bytes[2] & 0x80 != 0;
    if !(9..=16).contains(&max_bits) {
        return Err(format!("compress: {max_bits}-bit codes are not supported"));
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
    let total_bits = data
        .len()
        .checked_mul(8)
        .ok_or("compress: stream too large")?;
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
                return Err("compress: damaged stream".to_owned());
            }
            if out.len() == limit {
                return Err(format!("stream unpacks to more than {limit} bytes"));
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
            std::cmp::Ordering::Greater => return Err("compress: damaged stream".to_owned()),
        };
        while c as usize >= first_free {
            stack.push(suffix[c as usize]);
            c = prefix[c as usize];
        }
        first_byte = c as u8;
        stack.push(first_byte);
        if stack.len() > limit - out.len() {
            return Err(format!("stream unpacks to more than {limit} bytes"));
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
mod tests {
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
        // Wrap it in gzip by hand: header, raw deflate, trailer.
        let deflated = miniz_oxide::deflate::compress_to_vec(&tar, 6);
        let mut gz = vec![0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 3];
        gz.extend(deflated);
        gz.extend([0u8; 8]);
        let again = unpack("job.tgz", &gz).unwrap();
        assert_eq!(again, files);
    }

    #[test]
    fn byte_limits_include_plain_data_and_the_first_lzw_literal() {
        assert!(decompress(b"abc", 2).is_err());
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
