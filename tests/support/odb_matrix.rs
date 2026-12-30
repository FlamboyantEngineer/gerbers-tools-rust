//! A single PCB step with layer rows in the order supplied.

use std::fmt::Write as _;

pub(super) fn matrix(rows: &[(&str, &str, &str)]) -> String {
    let mut matrix = "STEP {\nCOL=1\nNAME=PCB\n}\n".to_owned();
    for (i, (name, kind, more)) in rows.iter().enumerate() {
        let row = i + 1;
        write!(
            matrix,
            "LAYER {{\nROW={row}\nCONTEXT=BOARD\nTYPE={kind}\nNAME={name}\n{more}\n}}\n"
        )
        .unwrap();
    }
    matrix
}
