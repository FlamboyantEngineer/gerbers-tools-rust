//! ZIP files for ODB++ reader and discovery tests.

use std::borrow::Cow;

/// Bitwise checksum independent of the reader's lookup table.
pub(super) fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, &b| {
        (0..8).fold(c ^ u32::from(b), |c, _| {
            c >> 1 ^ if c & 1 == 1 { 0xEDB8_8320 } else { 0 }
        })
    })
}

/// The archive and the central directory's offset. Tests can leave out or
/// damage a checksum while keeping both headers consistent.
pub(super) fn pack(
    files: &[(impl AsRef<str>, impl AsRef<[u8]>)],
    deflate: bool,
    checksum: impl Fn(&str, &[u8]) -> u32,
) -> (Vec<u8>, usize) {
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for (name, data) in files {
        let (name, data) = (name.as_ref(), data.as_ref());
        let at = u32::try_from(out.len()).unwrap();
        let packed = if deflate {
            Cow::Owned(miniz_oxide::deflate::compress_to_vec(data, 6))
        } else {
            Cow::Borrowed(data)
        };
        // Version, flags, method, time, date, CRC, sizes and name/extra lengths.
        let mut header = [0u8; 26];
        header[0] = 20;
        header[4] = if deflate { 8 } else { 0 };
        header[10..14].copy_from_slice(&checksum(name, data).to_le_bytes());
        header[14..18].copy_from_slice(&u32::try_from(packed.len()).unwrap().to_le_bytes());
        header[18..22].copy_from_slice(&u32::try_from(data.len()).unwrap().to_le_bytes());
        header[22..24].copy_from_slice(&u16::try_from(name.len()).unwrap().to_le_bytes());
        out.extend(b"PK\x03\x04");
        out.extend(header);
        out.extend(name.as_bytes());
        out.extend_from_slice(&packed);
        directory.extend(b"PK\x01\x02\x14\0");
        directory.extend(header);
        directory.extend([0; 10]);
        directory.extend(at.to_le_bytes());
        directory.extend(name.as_bytes());
    }
    let offset = out.len();
    let count = u16::try_from(files.len()).unwrap().to_le_bytes();
    let size = u32::try_from(directory.len()).unwrap();
    out.extend(directory);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend(count);
    out.extend(count);
    out.extend(size.to_le_bytes());
    out.extend(u32::try_from(offset).unwrap().to_le_bytes());
    out.extend([0; 2]);
    (out, offset)
}
