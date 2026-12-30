//! Borrowed inputs for ODB++ readers.

use gerber_tools::odb::OdbFile;

/// Keep both the original file names and the contents, including non-text bytes.
pub fn as_files<T: AsRef<[u8]>>(files: &[(String, T)]) -> Vec<OdbFile<'_>> {
    files
        .iter()
        .map(|(path, data)| OdbFile {
            path,
            data: data.as_ref(),
        })
        .collect()
}
