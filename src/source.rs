//! Files taken one after another from the source of a caller.

use ecad_model::files::SourceFiles;

use crate::error::FileFault;

/// Gives `take` the bytes of a file, without a copy of them.
///
/// # Errors
///
/// A file that is missing or cannot be read.
pub(crate) fn with_file<T>(
    source: &mut dyn SourceFiles,
    path: &str,
    take: impl FnOnce(&[u8]) -> T,
) -> Result<T, FileFault> {
    let (kind, reason) = match source.read(path) {
        Ok(Some(bytes)) => return Ok(take(&bytes)),
        Ok(None) => (None, String::new()),
        Err(e) => (Some(e.kind()), e.to_string()),
    };
    Err(FileFault {
        path: path.to_owned(),
        kind,
        reason,
    })
}
