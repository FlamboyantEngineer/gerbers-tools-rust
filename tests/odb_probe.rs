//! Finding ODB++ jobs without reading them: archives on disk and unpacked folders
//! (specs/ARCHIVES.md, GT-ARCHIVE-4, and specs/ODB.md, GT-ODB-1).

use gerber_tools::Error;
use gerber_tools::odb::archive::unpack;
use gerber_tools::odb::{
    Limits, find_jobs, is_archive_name, is_job_archive, is_job_archive_in, is_job_file, is_odb_tree,
};
use std::cell::Cell;
use std::io::{self, Cursor, Read, Seek, SeekFrom};

const MIB: usize = 1 << 20;

/// An archive that counts the bytes taken from it.
struct Counted<'a> {
    inner: Cursor<&'a [u8]>,
    read: &'a Cell<usize>,
}

impl Read for Counted<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read.set(self.read.get() + n);
        Ok(n)
    }
}

impl Seek for Counted<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.inner.seek(to)
    }
}

/// Whether the archive holds a job, and how many bytes it took to tell.
fn probe(bytes: &[u8]) -> (bool, usize) {
    let read = Cell::new(0);
    let archive = Counted {
        inner: Cursor::new(bytes),
        read: &read,
    };
    (is_job_archive_in(archive).unwrap(), read.get())
}

/// A zip of stored files, whose checksums are left out.
fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let offset = out.len() as u32;
        let size = (data.len() as u32).to_le_bytes();
        let mut packing = vec![20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        packing.extend(size);
        packing.extend(size);
        packing.extend((name.len() as u16).to_le_bytes());
        out.extend(b"PK\x03\x04");
        out.extend(&packing);
        out.extend([0; 2]);
        out.extend(name.as_bytes());
        out.extend(*data);
        central.extend(b"PK\x01\x02\x14\0");
        central.extend(&packing);
        central.extend([0; 12]);
        central.extend(offset.to_le_bytes());
        central.extend(name.as_bytes());
    }
    let count = (files.len() as u16).to_le_bytes();
    let start = (out.len() as u32).to_le_bytes();
    let size = (central.len() as u32).to_le_bytes();
    out.extend(central);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend(count);
    out.extend(count);
    out.extend(size);
    out.extend(start);
    out.extend([0; 2]);
    out
}

fn tar(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, data) in files {
        let mut header = [0; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        out.extend(header);
        out.extend(*data);
        out.resize(out.len().next_multiple_of(512), 0);
    }
    out.extend([0; 1024]);
    out
}

/// A gzip member without a checksum, stored so that its size is that of the data.
fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 3];
    out.extend(miniz_oxide::deflate::compress_to_vec(data, 0));
    out.extend([0; 8]);
    out
}

/// GT-ARCHIVE-4.1
#[test]
fn a_large_zip_is_told_from_its_directory() {
    let payload = vec![b'x'; 10 * MIB];
    // A name that only looks like a matrix, and one inside a file.
    let other = zip(&[
        ("src/matrix.h", b"x"),
        ("big.bin", &payload),
        ("note.txt", b"job/matrix/matrix"),
    ]);
    let (job, read) = probe(&other);
    assert!(!job && read < 100_000, "{job} after {read} bytes");
    let (job, read) = probe(&zip(&[
        ("big.bin", &payload),
        ("Job\\MATRIX\\Matrix.Z", b"x"),
    ]));
    assert!(job && read < 100_000, "{job} after {read} bytes");
}

/// GT-ARCHIVE-4.1
#[test]
fn a_large_tar_is_told_from_its_headers() {
    let payload = vec![b'x'; 10 * MIB];
    let (job, read) = probe(&tar(&[("big.bin", &payload), ("a/steps/x", b"x")]));
    assert!(!job && read < 100_000, "{job} after {read} bytes");
    let (job, read) = probe(&tar(&[("big.bin", &payload), ("job/matrix/matrix", b"x")]));
    assert!(job && read < 100_000, "{job} after {read} bytes");
}

/// GT-ARCHIVE-3.4: a name record of 1 MiB is read, a longer one refuses the archive.
#[test]
fn a_name_record_of_a_tar_holds_at_most_a_mebibyte() {
    let path = "job/matrix/matrix";
    let named = |kind: u8, size: usize| {
        let mut record = match kind {
            b'L' => path.as_bytes().to_vec(),
            _ => format!("26 path={path}\n").into_bytes(),
        };
        record.resize(size, 0);
        let mut archive = tar(&[("record", &record), ("short", b"x")]);
        archive[156] = kind;
        archive
    };
    for kind in *b"Lx" {
        let fits = named(kind, MIB);
        let files = unpack("a.tar", &fits, &Limits::default()).unwrap();
        assert_eq!(files, [(path.to_owned(), b"x".to_vec())]);
        assert!(probe(&fits).0);

        let long = named(kind, MIB + 1);
        let error = unpack("a.tar", &long, &Limits::default()).unwrap_err();
        assert!(matches!(error, Error::TooLarge(_)), "{error:?}");
        assert!(!probe(&long).0);
    }
}

/// GT-ARCHIVE-4.2
#[test]
fn a_gzip_stream_is_read_until_the_job_shows() {
    let payload = vec![b'x'; 10 * MIB];
    let job = tar(&[
        ("job/fonts/standard", b"x"),
        ("job/matrix/matrix", b"x"),
        ("job/steps/pcb/profile", &payload),
    ]);
    let (found, read) = probe(&gzip(&job));
    assert!(found && read < 200_000, "{found} after {read} bytes");
    // Two members, cut inside the big file.
    let (first, rest) = job.split_at(700);
    let joined = [gzip(first), gzip(rest)].concat();
    let (found, read) = probe(&joined);
    assert!(found && read < 200_000, "{found} after {read} bytes");

    let late = tar(&[("big.bin", &payload), ("job/matrix/matrix", b"x")]);
    assert!(probe(&gzip(&late)).0);
    let none = gzip(&tar(&[("big.bin", &payload), ("notes/matrix", b"x")]));
    let (found, read) = probe(&none);
    assert!(!found && read <= none.len(), "{found} after {read} bytes");
    // What is packed is no archive: a look at its start is enough.
    let (found, read) = probe(&gzip(&payload));
    assert!(!found && read < 200_000, "{found} after {read} bytes");
}

/// GT-ARCHIVE-4.3
#[test]
fn an_archive_inside_gzip_or_compress_is_unpacked_to_tell() {
    let job = zip(&[("job/matrix/matrix", b"x")]);
    let mut packed = gzip(&job);
    let end = packed.len() - 8;
    packed.truncate(end);
    packed.extend(crc32(&job).to_le_bytes());
    packed.extend((job.len() as u32).to_le_bytes());
    assert!(is_job_archive("job.zip.gz", &packed));
    assert!(probe(&packed).0);
    let features = include_bytes!("odb/compress/features.Z");
    assert!(!probe(features).0);
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, &b| {
        (0..8).fold(c ^ u32::from(b), |c, _| {
            c >> 1 ^ if c & 1 == 1 { 0xEDB8_8320 } else { 0 }
        })
    })
}

/// A file that may not be read.
struct Unreadable;

impl Read for Unreadable {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

impl Seek for Unreadable {
    fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
        Ok(0)
    }
}

/// GT-ARCHIVE-4.4: damage is no job, a reader that fails is an error.
#[test]
fn damage_is_no_job_and_a_failing_reader_is_an_error() {
    let whole = tar(&[("a", b"x"), ("job/matrix/matrix", b"x")]);
    for damaged in [
        &b""[..],
        b"G04 x*",
        &whole[..1100],
        &gzip(&whole)[..1100],
        &gzip(&whole)[..12],
        &zip(&[("job/matrix/matrix", b"x")])[..40],
        b"\x1f\x8b\x08\x00",
        b"\x1f\x9d",
    ] {
        assert!(!probe(damaged).0, "{} bytes", damaged.len());
    }

    let error = is_job_archive_in(Unreadable).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
}

/// GT-ODB-1.1, GT-ODB-1.2, GT-ODB-1.6
#[test]
fn only_a_matrix_in_its_own_folder_identifies_a_job() {
    let path = r".\Étage\MATRIX\matrix.Gz";
    assert!(is_odb_tree([path]));
    assert_eq!(find_jobs(&[path]), []);
    let other = [
        "notmatrix/matrix",
        "matrix//matrix",
        "matrix/matrix.gz.z",
        "matrix/matrix.zip",
        "matrix/matrix/",
    ];
    assert!(!is_odb_tree(other));
    assert_eq!(find_jobs(&other), []);
    let paths = [
        "Étage/MATRIX/Matrix.gZ",
        "Étage/matrix/MATRIX",
        "Étage/steps/a",
    ];
    let jobs = find_jobs(&paths);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].root, "Étage");
    assert_eq!(jobs[0].matrix, paths[1]);
    assert_eq!(jobs[0].files, paths);
}

/// GT-ODB-1.6
#[test]
fn every_matrix_is_a_job_with_the_files_of_its_folders() {
    let paths = [
        "amp/matrix/matrix.Z",
        "amp/matrix/matrix",
        "amp/STEPS/pcb/profile",
        "amp/readme.txt",
        "amp/review/steps/notes.txt",
        "psu/matrix/matrix.z",
        "psu/symbols/round/features",
        "steps/other.txt",
    ];
    let jobs = find_jobs(&paths);
    let found: Vec<_> = jobs
        .iter()
        .map(|j| (j.root.as_str(), j.matrix.as_str(), j.files.len()))
        .collect();
    assert_eq!(
        found,
        [("amp", paths[1], 3), ("psu", paths[5], 2)],
        "{jobs:?}"
    );
    assert_eq!(jobs[0].files, paths[..3]);
    // The matrix can lie at the root, beside a job in a folder.
    let jobs = find_jobs(&["matrix/matrix", "steps/pcb/profile", "old/matrix/matrix"]);
    let roots: Vec<_> = jobs
        .iter()
        .map(|j| (j.root.as_str(), j.files.len()))
        .collect();
    assert_eq!(roots, [("", 2), ("old", 1)]);
    assert_eq!(find_jobs(&["amp/matrix.txt", "matrix"]), []);

    assert!(is_job_file("amp", "amp/steps/pcb/layers/new/features"));
    assert!(!is_job_file("amp", "amp2/steps/pcb/profile"));
    assert!(!is_job_file("amp", "amp/steps"));
}

/// GT-ODB-1.7
#[test]
fn archives_are_known_by_name() {
    for name in [
        "a.TGZ", "a.tar.gz", "a.tar", "a.tar.Z", "a.zip", "a.odb", "a.odb++", "a.odbpp", "é.ODB",
    ] {
        assert!(is_archive_name(name), "{name}");
    }
    for name in ["a.gz", "features.z", "odb", "a.gbr", "Ωtar", ""] {
        assert!(!is_archive_name(name), "{name}");
    }
}
