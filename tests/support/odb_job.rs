//! A synthetic ODB++ job with one step.

use ecad_model::{Board, Design};
use gerber_tools::odb::{self, Options};

#[path = "odb_files.rs"]
mod odb_files;
pub(super) use odb_files::as_files;

#[path = "odb_matrix.rs"]
mod odb_matrix;

pub(super) type Rows<'a> = &'a [(&'a str, &'a str, &'a str)];

pub(super) const PROFILE: &str =
    "UNITS=MM\nS P 0\nOB 0 0 I\nOS 0 10\nOS 10 10\nOS 10 0\nOS 0 0\nOE\nSE\n";

/// The files of a job in the folder `j`: the matrix `rows` (name, type, more fields), the files
/// `extra` of its step, and an outline of 10 by 10 mm. A leading slash puts a file at the job root.
pub(super) fn job(rows: Rows<'_>, extra: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut files = vec![
        ("j/matrix/matrix".to_owned(), odb_matrix::matrix(rows)),
        ("j/steps/pcb/profile".to_owned(), PROFILE.to_owned()),
    ];
    for (path, text) in extra {
        let path = match path.strip_prefix('/') {
            Some(root) => format!("j/{root}"),
            None => format!("j/steps/pcb/{path}"),
        };
        files.push((path, (*text).to_owned()));
    }
    files
}

#[track_caller]
pub(super) fn read(rows: Rows<'_>, extra: &[(&str, &str)]) -> Design {
    let files = job(rows, extra);
    odb::read_files("j", &as_files(&files), &Options::default()).unwrap()
}

#[track_caller]
pub(super) fn board(d: &Design) -> &Board {
    d.board.as_ref().unwrap()
}
