//! In-memory Gerber sets for statistics tests.

use gerber_tools::{SetOptions, SetRead, SourceBytes, read_set_with};

pub(super) fn read(files: &[(&str, String)]) -> SetRead {
    let files: Vec<_> = files
        .iter()
        .map(|(name, text)| SourceBytes {
            name,
            data: text.as_bytes(),
        })
        .collect();
    read_set_with(&files, &SetOptions::default())
}
