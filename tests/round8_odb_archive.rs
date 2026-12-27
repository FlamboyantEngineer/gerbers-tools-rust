//! Round 8: tar archives of ODB++ jobs that other tools write, and cut ones.

use gerber_tools::Error;
use gerber_tools::odb::{self, Limits, Options, archive};

const MATRIX: &str = "STEP {\nCOL=1\nNAME=PCB\n}\nLAYER {\nROW=1\nCONTEXT=BOARD\nTYPE=SIGNAL\n\
    NAME=TOP\n}\n";
const TOP: &str = "UNITS=MM\n$0 r1000\nP 1 1 0 P 0 0\n";

/// One tar member, its header changed by `edit` before the checksum is written.
fn member(name: &str, data: &str, edit: impl Fn(&mut [u8])) -> Vec<u8> {
    let mut h = vec![0u8; 512];
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[100..107].copy_from_slice(b"0000644");
    h[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
    h[156] = b'0';
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    edit(&mut h);
    h[148..156].copy_from_slice(b"        ");
    let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
    h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
    h.extend(data.as_bytes());
    h.resize(h.len().div_ceil(512) * 512, 0);
    h
}

/// GO8-12: an incremental GNU archive keeps the access and change times where a POSIX header
/// has the path prefix.
#[test]
fn gnu_tar_access_times_are_not_a_path_prefix() {
    let gnu = |time: &'static str| {
        move |h: &mut [u8]| {
            h[257..265].copy_from_slice(b"ustar  \0");
            h[345..356].copy_from_slice(time.as_bytes());
            h[357..368].copy_from_slice(b"14712345670");
        }
    };
    let mut tar = member("job/matrix/matrix", MATRIX, gnu("14712345671"));
    let top = "job/steps/pcb/layers/top/features";
    tar.extend(member(top, TOP, gnu("14712345672")));
    tar.extend([0; 1024]);
    let names = archive::entry_names("job.tar", &tar, &Limits::default()).unwrap();
    assert_eq!(names, ["job/matrix/matrix", top]);
    let d = odb::read_archive("job.tar", &tar, &Options::default()).unwrap();
    assert_eq!(d.board.unwrap().graphics.len(), 1);
    // A POSIX prefix still counts.
    let posix = member("matrix", MATRIX, |h| {
        h[345..355].copy_from_slice(b"job/matrix");
    });
    let names = archive::entry_names("job.tar", &posix, &Limits::default()).unwrap();
    assert_eq!(names, ["job/matrix/matrix"]);
}

/// GO8-19 (f)
#[test]
fn a_tar_cut_inside_a_header_is_damaged() {
    let first = member("job/matrix/matrix", MATRIX, |_| {});
    let mut tar = first.clone();
    tar.extend(member("job/steps/pcb/layers/top/features", TOP, |_| {}));
    for cut in [1, 300, 511] {
        let r = archive::entry_names("job.tar", &tar[..first.len() + cut], &Limits::default());
        assert!(matches!(r, Err(Error::Archive(_))), "{cut}: {r:?}");
    }
    // An archive without its end blocks, or with a short one, is whole.
    for end in [0, 100] {
        let mut whole = tar.clone();
        whole.extend(vec![0; end]);
        assert_eq!(
            archive::entry_names("job.tar", &whole, &Limits::default())
                .unwrap()
                .len(),
            2
        );
    }
}
