//! Parse a fabrication job successfully, reject a damaged job and reuse the same inputs.

use std::fs;
use std::hash::{DefaultHasher, Hasher};

use gerber_tools::{SourceFile, read_group};

fn checksum(bytes: &[u8]) -> u64 {
    let mut hash = DefaultHasher::new();
    hash.write(bytes);
    hash.finish()
}

#[test]
fn bad_job_leaves_the_plot_and_drills_unchanged() {
    const PLOT: &str = "tests/fixtures/arc-strokes/full-circle.gbr";
    const DRILL: &str = "tests/fixtures/drill/hit.drl";
    const JOB: &str = r#"{"FilesAttributes":[{"Path":"trace.gbr","FileFunction":"Copper,L1,Top"},{"Path":"holes.drl"}]}"#;

    let plot = fs::read_to_string(PLOT).unwrap();
    let drill = fs::read_to_string(DRILL).unwrap();
    let before = [checksum(plot.as_bytes()), checksum(drill.as_bytes())];

    // Only the in-memory manifest changes. Never rewrite the reference files.
    let read = |job: &str| {
        read_group(&[
            SourceFile {
                name: "test.gbrjob",
                text: job,
            },
            SourceFile {
                name: "trace.gbr",
                text: &plot,
            },
            SourceFile {
                name: "holes.drl",
                text: &drill,
            },
        ])
    };
    let design = read(JOB).unwrap();
    let board = design.board.as_ref().unwrap();
    // The plot draws one full circle in each direction.
    assert_eq!(board.graphics.len(), 2);
    assert_eq!(board.holes.len(), 1);
    assert!(read(JOB.trim_end_matches('}')).is_err());

    let after = [fs::read(PLOT).unwrap(), fs::read(DRILL).unwrap()];
    assert_eq!(after.each_ref().map(|data| checksum(data)), before);
    assert_eq!(after[0], plot.as_bytes());
    assert_eq!(after[1], drill.as_bytes());
    assert_eq!(read(JOB).unwrap(), design);
}
