//! What files an archive holds, read from its directory or headers through any reader, so that
//! an archive on disk can be asked without loading it.

use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::ops::ControlFlow;

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

use super::Limits;
use super::archive::{Container, MAX_UNPACKED, entry_names, sniff};
use crate::Error;

/// One file of an archive.
pub(super) struct Entry {
    pub(super) name: String,
    /// Where its contents are in a tar, or its local header in a zip.
    pub(super) at: usize,
    /// Its size once unpacked.
    pub(super) size: usize,
    /// How a zip packed it; `None` in a tar.
    pub(super) zip: Option<ZipPacking>,
}

/// What the central directory of a zip says about the contents of a file.
#[derive(Clone, Copy)]
pub(super) struct ZipPacking {
    pub(super) method: usize,
    pub(super) crc: usize,
    /// Its size in the archive.
    pub(super) size: usize,
}

/// Longest long name of GNU tar or pax header that is read, in bytes. Real ones are paths and a
/// few attributes; the size field alone could ask for the memory of a whole archive.
const MAX_NAME_RECORD: usize = 1 << 20;
/// Bytes of a gzip stream inflated at a time.
const WINDOW: usize = 1 << 16;
/// Bytes at the start of a tar that tell what it is: one header.
const BLOCK: usize = 512;

/// A problem of the archive and not of the reader: [`archive_error`] gives the [`Error`] back.
fn refused(error: Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

fn damaged(why: impl Into<String>) -> io::Error {
    refused(Error::Damaged(why.into()))
}

pub(super) fn too_many_bytes(limits: &Limits) -> Error {
    Error::TooLarge(format!(
        "archive unpacks to more than {} bytes",
        limits.unpacked
    ))
}

fn too_many_files(limits: &Limits) -> Error {
    Error::TooLarge(format!("archive holds more than {} files", limits.entries))
}

/// The error of an archive that is in memory, where reading itself cannot fail.
fn archive_error(error: io::Error) -> Error {
    error
        .downcast::<Error>()
        .unwrap_or_else(|e| Error::Damaged(e.to_string()))
}

/// The files of a tar or zip in memory, in archive order; none for other bytes.
pub(super) fn list(bytes: &[u8], limits: &Limits) -> Result<Vec<Entry>, Error> {
    let mut found = Vec::new();
    let mut keep = |entry| {
        found.push(entry);
        ControlFlow::Continue(())
    };
    let mut source = Source::new(io::Cursor::new(bytes)).map_err(archive_error)?;
    match sniff(bytes) {
        Container::Zip => zip_entries(&mut source, limits, &mut keep),
        Container::Tar => tar_entries(&mut source, limits, &mut keep),
        Container::Gzip | Container::Compress | Container::Plain => Ok(()),
    }
    .map_err(archive_error)?;
    Ok(found)
}

/// Whether an archive holds a file whose path is `wanted`, up to the first one. A zip is
/// answered from its directory and a tar from its headers; gzip is inflated in a small window.
/// Only `compress`, or a zip inside gzip, is read as a whole.
///
/// # Errors
///
/// Those of the reader. A damaged archive has no such file.
pub(super) fn holds(
    reader: impl Read + Seek,
    mut wanted: impl FnMut(&str) -> bool,
) -> io::Result<bool> {
    let mut found = false;
    let mut look = |entry: Entry| {
        found = wanted(&entry.name);
        if found {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let limits = &Limits::default();
    let mut source = Source::new(reader)?;
    let mut head = [0; BLOCK];
    let filled = fill(&mut source, &mut head)?;
    source.go_to(0)?;
    let result = match sniff(&head[..filled]) {
        Container::Zip => zip_entries(&mut source, limits, &mut look),
        Container::Tar => tar_entries(&mut source, limits, &mut look),
        Container::Gzip => {
            let mut inflated = Gunzip::new(&mut source);
            match inflated.fill_buf().map(sniff) {
                Ok(Container::Tar) => tar_entries(&mut inflated, limits, &mut look),
                Ok(Container::Zip) => whole(&mut source, limits, &mut look),
                Ok(Container::Gzip | Container::Compress | Container::Plain) => Ok(()),
                Err(e) => Err(e),
            }
        }
        Container::Compress => whole(&mut source, limits, &mut look),
        Container::Plain => Ok(()),
    };
    match result {
        Ok(()) => Ok(found),
        // An archive that ends inside something is damaged too.
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
            ) =>
        {
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

/// Gives the names of an archive that has to be in memory.
fn whole<R: Read + Seek>(
    source: &mut Source<R>,
    limits: &Limits,
    file: &mut impl FnMut(Entry) -> ControlFlow<()>,
) -> io::Result<()> {
    if source.len > limits.unpacked as u64 {
        return Ok(());
    }
    source.go_to(0)?;
    let mut bytes = Vec::new();
    source.read_to_end(&mut bytes)?;
    for name in entry_names("", &bytes, limits).map_err(refused)? {
        let entry = Entry {
            name,
            at: 0,
            size: 0,
            zip: None,
        };
        if file(entry).is_break() {
            break;
        }
    }
    Ok(())
}

/// Bytes in order, with a way past those that are not needed.
trait Stream: BufRead {
    /// Moves on by `n` bytes, or to the end when there are fewer; returns how far.
    fn skip_ahead(&mut self, n: usize) -> io::Result<usize>;
}

/// A reader that knows its length and place.
struct Source<R> {
    inner: BufReader<R>,
    at: u64,
    len: u64,
}

impl<R: Read + Seek> Source<R> {
    /// The whole of `reader`, from its start.
    fn new(mut reader: R) -> io::Result<Self> {
        let len = reader.seek(SeekFrom::End(0))?;
        reader.seek(SeekFrom::Start(0))?;
        Ok(Self {
            inner: BufReader::new(reader),
            at: 0,
            len,
        })
    }

    /// Moves to `at`, or to the end when that is before it. What is buffered stays.
    fn go_to(&mut self, at: u64) -> io::Result<()> {
        let at = at.min(self.len);
        self.inner.seek_relative(at as i64 - self.at as i64)?;
        self.at = at;
        Ok(())
    }
}

impl<R: Read> Read for Source<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.at += n as u64;
        Ok(n)
    }
}

impl<R: Read> BufRead for Source<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.inner.fill_buf()
    }

    fn consume(&mut self, n: usize) {
        self.inner.consume(n);
        self.at += n as u64;
    }
}

impl<R: Read + Seek> Stream for Source<R> {
    fn skip_ahead(&mut self, n: usize) -> io::Result<usize> {
        let n = self.len.saturating_sub(self.at).min(n as u64);
        self.inner.seek_relative(n as i64)?;
        self.at += n;
        Ok(n as usize)
    }
}

/// The contents of a gzip stream, its members joined. Their checksums are not checked.
struct Gunzip<R> {
    input: R,
    state: Box<InflateState>,
    /// Whether `state` is inside a member.
    open: bool,
    ended: bool,
    window: Vec<u8>,
    /// The bytes of `window` that were not taken yet.
    ready: std::ops::Range<usize>,
    /// Bytes that may still come out.
    left: usize,
}

impl<R: BufRead> Gunzip<R> {
    fn new(input: R) -> Self {
        Self {
            input,
            state: InflateState::new_boxed(DataFormat::Raw),
            open: false,
            ended: false,
            window: vec![0; WINDOW],
            ready: 0..0,
            left: MAX_UNPACKED,
        }
    }

    /// Starts the next member; ends at the end of the input, which zeros may fill up.
    fn open_member(&mut self) -> io::Result<()> {
        loop {
            let input = self.input.fill_buf()?;
            match input.first() {
                None => {
                    self.ended = true;
                    return Ok(());
                }
                Some(0) => {
                    let zeros = input.iter().take_while(|&&b| b == 0).count();
                    self.input.consume(zeros);
                }
                Some(_) => break,
            }
        }
        gzip_header(&mut self.input)?;
        self.state.reset(DataFormat::Raw);
        self.open = true;
        Ok(())
    }

    /// Fills the window, or as much of it as there is.
    fn refill(&mut self) -> io::Result<()> {
        let mut end = 0;
        while end < self.window.len() && !self.ended {
            if !self.open {
                self.open_member()?;
                continue;
            }
            let input = self.input.fill_buf()?;
            let r = inflate(
                &mut self.state,
                input,
                &mut self.window[end..],
                MZFlush::None,
            );
            self.input.consume(r.bytes_consumed);
            end += r.bytes_written;
            match r.status {
                Ok(MZStatus::StreamEnd) => {
                    // The checksum and the size.
                    self.input.read_exact(&mut [0; 8])?;
                    self.open = false;
                }
                Ok(_) | Err(MZError::Buf) => {
                    if r.bytes_consumed == 0 && r.bytes_written == 0 {
                        return Err(damaged("deflate stream is cut short"));
                    }
                }
                Err(_) => return Err(damaged("damaged deflate stream")),
            }
        }
        self.left = self.left.checked_sub(end).ok_or_else(|| {
            refused(Error::TooLarge(format!(
                "stream unpacks to more than {MAX_UNPACKED} bytes"
            )))
        })?;
        self.ready = 0..end;
        Ok(())
    }
}

impl<R: BufRead> Read for Gunzip<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.fill_buf()?.read(buf)?;
        self.consume(n);
        Ok(n)
    }
}

impl<R: BufRead> BufRead for Gunzip<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.ready.is_empty() {
            self.refill()?;
        }
        Ok(&self.window[self.ready.clone()])
    }

    fn consume(&mut self, n: usize) {
        self.ready.start = (self.ready.start + n).min(self.ready.end);
    }
}

impl<R: BufRead> Stream for Gunzip<R> {
    fn skip_ahead(&mut self, n: usize) -> io::Result<usize> {
        let mut left = n;
        while left > 0 {
            let ready = self.fill_buf()?.len().min(left);
            if ready == 0 {
                break;
            }
            self.consume(ready);
            left -= ready;
        }
        Ok(n - left)
    }
}

/// Moves `input` past the header of a gzip member, to its DEFLATE data.
pub(super) fn gzip_header(input: &mut impl BufRead) -> io::Result<()> {
    let mut head = [0; 10];
    input.read_exact(&mut head)?;
    let flags = head[3];
    if head[..3] != [0x1F, 0x8B, 8] || flags & 0xE0 != 0 {
        return Err(damaged("gzip: not a gzip member with a deflate stream"));
    }
    let mut pair = [0; 2];
    if flags & 4 != 0 {
        input.read_exact(&mut pair)?;
        input.read_exact(&mut vec![0; usize::from(u16::from_le_bytes(pair))])?;
    }
    // The file name and the comment, each up to a zero.
    for bit in [8, 16] {
        let mut byte = [u8::from(flags & bit != 0)];
        while byte != [0] {
            input.read_exact(&mut byte)?;
        }
    }
    if flags & 2 != 0 {
        input.read_exact(&mut pair)?;
    }
    Ok(())
}

/// The number at `at` of a header that is known to be longer.
fn le16(header: &[u8], at: usize) -> usize {
    usize::from(u16::from_le_bytes([header[at], header[at + 1]]))
}

fn le32(header: &[u8], at: usize) -> usize {
    le16(header, at) | le16(header, at + 2) << 16
}

/// Reads until `buf` is full or the input ends; returns the number of bytes read.
fn fill(input: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match input.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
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

/// Whether bytes start with a tar header.
pub(super) fn is_tar(bytes: &[u8]) -> bool {
    if bytes.len() < BLOCK {
        return false;
    }
    if &bytes[257..262] == b"ustar" {
        return true;
    }
    // Old (v7) tar has no magic: check the header checksum.
    let stored = octal(&bytes[148..156]);
    let sum: u64 = bytes[..BLOCK]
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

fn c_string(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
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

/// Gives `file` every file of a tar, until it breaks.
fn tar_entries(
    source: &mut impl Stream,
    limits: &Limits,
    file: &mut impl FnMut(Entry) -> ControlFlow<()>,
) -> io::Result<()> {
    let cut = || damaged("tar: archive is cut short");
    let mut count = 0usize;
    let mut total = 0usize;
    let mut at = 0usize;
    let mut long_name: Option<String> = None;
    let mut pax_path: Option<String> = None;
    let mut h = [0; BLOCK];
    loop {
        let filled = fill(source, &mut h)?;
        if h[..filled].iter().all(|&b| b == 0) {
            return Ok(());
        }
        // A file cut inside a header, unless what is left is only padding.
        if filled < BLOCK {
            return Err(cut());
        }
        at = at.saturating_add(BLOCK);
        let size = tar_size(&h[124..136]).ok_or_else(|| damaged("tar: bad size field"))?;
        let size = usize::try_from(size).map_err(|_| damaged("tar: entry too large"))?;
        let mut left = size;
        match h[156] {
            kind @ (b'L' | b'x') => {
                if size > MAX_NAME_RECORD {
                    return Err(refused(Error::TooLarge(format!(
                        "tar: a name record holds more than {MAX_NAME_RECORD} bytes"
                    ))));
                }
                let mut record = vec![0; size];
                if fill(source, &mut record)? < size {
                    return Err(cut());
                }
                left = 0;
                if kind == b'L' {
                    long_name = Some(c_string(&record));
                } else {
                    pax_path = pax_record(&record, "path");
                }
            }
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
                if total > limits.unpacked {
                    return Err(refused(too_many_bytes(limits)));
                }
                if count >= limits.entries {
                    return Err(refused(too_many_files(limits)));
                }
                count += 1;
                let entry = Entry {
                    name,
                    at,
                    size,
                    zip: None,
                };
                if file(entry).is_break() {
                    return Ok(());
                }
            }
            _ => {
                long_name = None;
                pax_path = None;
            }
        }
        if source.skip_ahead(left)? < left {
            return Err(cut());
        }
        let padded = size
            .checked_next_multiple_of(BLOCK)
            .ok_or_else(|| damaged("tar: entry too large"))?;
        // The last file may lack its padding: then the next header is missing too.
        source.skip_ahead(padded - size)?;
        at = at.saturating_add(padded);
    }
}

/// Gives `file` every file of a zip's central directory (at most 65 535, the format's limit),
/// until it breaks.
fn zip_entries<R: Read + Seek>(
    source: &mut Source<R>,
    limits: &Limits,
    file: &mut impl FnMut(Entry) -> ControlFlow<()>,
) -> io::Result<()> {
    let unsupported = || {
        let why = "zip: ZIP64 archives are not supported".to_owned();
        refused(Error::Unsupported(why))
    };
    // The end of central directory record is in the last 64 KiB + 22 bytes.
    source.go_to(source.len.saturating_sub(65_557))?;
    let mut tail = Vec::new();
    source.read_to_end(&mut tail)?;
    let end = tail
        .windows(22)
        .rev()
        .find(|w| w.starts_with(b"PK\x05\x06"))
        .ok_or_else(|| damaged("zip: no central directory"))?;
    let (count, at) = (le16(end, 10), le32(end, 16));
    if count == 0xFFFF || at == 0xFFFF_FFFF {
        return Err(unsupported());
    }
    source.go_to(at as u64)?;
    let mut h = [0; 46];
    let mut files = 0;
    for _ in 0..count {
        let bad = || damaged("zip: damaged central directory");
        if fill(source, &mut h)? < h.len() || !h.starts_with(b"PK\x01\x02") {
            return Err(bad());
        }
        let mut name = vec![0; le16(&h, 28)];
        if fill(source, &mut name)? < name.len() {
            return Err(bad());
        }
        // One that is cut in what follows its name has no next entry, if another is due.
        source.skip_ahead(le16(&h, 30) + le16(&h, 32))?;
        let packing = ZipPacking {
            method: le16(&h, 10),
            crc: le32(&h, 16),
            size: le32(&h, 20),
        };
        let entry = Entry {
            name: String::from_utf8_lossy(&name).replace('\\', "/"),
            at: le32(&h, 42),
            size: le32(&h, 24),
            zip: Some(packing),
        };
        if entry.name.ends_with('/') {
            continue;
        }
        if le32(&h, 20) == 0xFFFF_FFFF || entry.size == 0xFFFF_FFFF {
            return Err(unsupported());
        }
        if files >= limits.entries {
            return Err(refused(too_many_files(limits)));
        }
        files += 1;
        if file(entry).is_break() {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GT-ARCHIVE-4.2: a large file is passed in pieces, not held.
    #[test]
    fn a_large_file_in_gzip_is_passed_in_one_window() {
        let size = 10 << 20;
        let mut header = [0; BLOCK];
        header[..3].copy_from_slice(b"big");
        header[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        let mut tar = header.to_vec();
        tar.resize(BLOCK + size, 0);
        let packed = super::super::archive::tests::gzip(&tar);
        let mut inflated = Gunzip::new(&packed[..]);
        let mut names = Vec::new();
        tar_entries(&mut inflated, &Limits::default(), &mut |e| {
            names.push((e.name, e.size));
            ControlFlow::Continue(())
        })
        .unwrap();
        assert_eq!(names, [("big".to_owned(), size)]);
        assert_eq!(inflated.window.capacity(), WINDOW);
        assert_eq!(inflated.left, MAX_UNPACKED - tar.len());
    }
}
