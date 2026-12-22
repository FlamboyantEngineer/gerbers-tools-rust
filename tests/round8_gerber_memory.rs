//! Small files that asked for gigabytes stay inside a bound (review round 8: GB8-1 to GB8-4,
//! FZ8-7). One test, alone in its process, since it measures the memory of the process.
#![cfg(target_os = "linux")]

use std::fmt::Write as _;

/// The most memory this process has held, in MB.
fn peak() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmHWM")).unwrap();
    let kb: usize = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    kb / 1024
}

#[test]
fn small_files_stay_small() {
    let head = "%FSLAX46Y46*%%MOMM*%";
    let mut comb = format!("{head}%AMA*4,1,20001,0,-1");
    let mut grid = format!("{head}%AMA*");
    for k in 0..10_000 {
        let x = f64::from(k) * 0.01;
        write!(comb, ",{x:.3},0,{:.3},1", x + 0.005).unwrap();
        if k < 1_000 {
            write!(
                grid,
                "20,1,.005,0,{x:.2},11,{x:.2},0*20,1,.005,{x:.2},0,{x:.2},11,0*"
            )
            .unwrap();
        }
    }
    comb += ",100,-1,0,-1,0*%%ADD10A*%D10*X0Y0D02*X900000000Y0D01*M02*";
    grid += "%%ADD10A*%D10*X0Y0D03*M02*";
    let block = format!(
        "{head}%ADD10C,99000*%%ABD11*%D10*%SRX100000Y1I0J0*%X0Y0D03*%SR*%%LPC*%X0D03*%LPD*%\
         %AB*%D11*X0Y0D02*X1D01*M02*"
    );
    let thermals = format!(
        "{head}%AMA*{}%%ADD10A*%M02*",
        "7,0,0,99999,9999,1,0*".repeat(5_000)
    );
    let mut star = format!("{head}%AMA*4,1,400");
    for k in 0..=400 {
        let (sin, cos) = (std::f64::consts::TAU * f64::from(k % 400) / 400.0).sin_cos();
        let r = if k % 2 == 0 { 1.0 } else { 0.6 };
        write!(star, ",{:.4},{:.4}", r * cos, r * sin).unwrap();
    }
    star += ",0*%%ADD10A*%D10*G75*X50000000Y0D02*G03X-50000000Y0I-50000000J0D01*M02*";
    for (what, text, items) in [
        ("comb", comb, 2),
        ("grid", grid, 0),
        ("block", block, 0),
        ("thermals", thermals, 0),
        ("star", star, 2),
    ] {
        let start = std::time::Instant::now();
        let image = gerber_tools::gerber::read(&text);
        let limits = image
            .warnings
            .iter()
            .filter(|w| w.code == "gerber.gerber.limit")
            .count();
        assert_eq!((image.items.len(), limits), (items, 1), "{what}");
        assert!(
            start.elapsed().as_secs() < 60,
            "{what}: {:?}",
            start.elapsed()
        );
        assert!(peak() < 500, "{what}: {} MB", peak());
    }
}
